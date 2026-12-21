use crate::ast::*;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct Diag {
    pub category: &'static str,
    pub message: String,
    pub line: usize,
    pub col: usize,
    pub node: Option<NodeId>,
}

impl Diag {
    fn new(
        category: &'static str,
        message: impl Into<String>,
        line: usize,
        col: usize,
        node: Option<NodeId>,
    ) -> Self {
        Self { category, message: message.into(), line, col, node }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RType {
    Int,
    Float,
    Bool,
    Str,
    Empty,
    Error,
    Named(String),
    Option(Box<RType>),
    Result(Box<RType>, Box<RType>),
    List(Box<RType>),
    Map(Box<RType>, Box<RType>),
    Any,
    /// L5b: an actor handle — the routing id returned by `spawn Name { ... }`.
    /// Only produced by spawn expressions (never by a type annotation), so an
    /// actor handle cannot be confused with a plain Int.
    Actor(String),
    /// L3: `fn(A, B) -> R` — a closure. Values are environment pointers.
    Func(Vec<RType>, Box<RType>),
    /// L3: `&TraitName` — trait reference for dynamic dispatch.
    /// Holds a pointer to an object and its vtable.
    TraitRef(String),
    /// I1: sized integer/float widths. Int is i64 and Float is f64; these are
    /// the narrower explicit widths used at FFI/system boundaries so C
    /// signatures match exactly.
    I8,
    I16,
    I32,
    U8,
    U16,
    U32,
    U64,
    F32,
    /// I2: an opaque C pointer with a phantom tag. One pointer wide; never
    /// dereferenceable, and `Handle[A]` is not `Handle[B]`.
    Handle(String),
}

impl RType {
    fn from_ast(ty: &Type, self_ty: &RType) -> RType {
        match ty {
            Type::Named(n) if n == "Self" => self_ty.clone(),
            Type::Named(n) => match n.as_str() {
                "Int" => RType::Int,
                "Float" => RType::Float,
                "Bool" => RType::Bool,
                "String" | "Str" => RType::Str,
                "Empty" => RType::Empty,
                "Error" => RType::Error,
                "Any" => RType::Any,
                "i8" => RType::I8,
                "i16" => RType::I16,
                "i32" => RType::I32,
                "u8" => RType::U8,
                "u16" => RType::U16,
                "u32" => RType::U32,
                "u64" => RType::U64,
                "f32" => RType::F32,
                _ => RType::Named(n.clone()),
            },
            Type::Option(inner) => RType::Option(Box::new(RType::from_ast(inner, self_ty))),
            Type::Result(t, e) => RType::Result(
                Box::new(RType::from_ast(t, self_ty)),
                Box::new(RType::from_ast(e, self_ty)),
            ),
            Type::List(inner) => RType::List(Box::new(RType::from_ast(inner, self_ty))),
            Type::Map(k, v) => RType::Map(
                Box::new(RType::from_ast(k, self_ty)),
                Box::new(RType::from_ast(v, self_ty)),
            ),
            Type::Func(args, ret) => RType::Func(
                args.iter()
                    .map(|a| RType::from_ast(a, self_ty))
                    .collect(),
                Box::new(RType::from_ast(ret, self_ty)),
            ),
            Type::TraitRef(name) => RType::TraitRef(name.clone()),
            // I2: the tag is a phantom name; nothing is resolved for it.
            Type::Handle(tag) => RType::Handle(tag.clone()),
        }
    }
}

/// I2: the tag carried by the `null` literal. It is the top of the handle
/// lattice - comparable to any handle, and rejected wherever a handle would be
/// *bound* without a declared tag.
pub const NULL_TAG: &str = "*";

/// I2: `Handle` is opaque. Field reads, indexing, and method calls on one are
/// the operations a raw pointer does not have.
fn is_handle_rt(rt: &RType) -> bool {
    matches!(rt, RType::Handle(_))
}

/// I8: the subset of types that cross the C ABI as a single machine word.
/// An `export fn` is limited to these in v1 so the host-facing signature is
/// unambiguous on both COFF and ELF.
fn is_abi_scalar(rt: &RType) -> bool {
    matches!(
        rt,
        RType::Int
            | RType::Float
            | RType::Bool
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

/// L3: Check if one contract expression subsumes another.
/// For `requires`: impl's requires should be weaker or equal (accepts at least as many inputs)
/// For `ensures`: impl's ensures should be stronger or equal (guarantees at least as much)
/// Returns true if `impl_expr` subsumes `trait_expr` for the given contract kind.
fn contract_subsumes(
    trait_expr: &Expr,
    impl_expr: &Expr,
    is_requires: bool,
) -> bool {
    // Syntactic equality is always sufficient
    if trait_expr == impl_expr {
        return true;
    }

    // Special cases for boolean literals
    match (trait_expr, impl_expr) {
        // For requires: `true` is the weakest precondition (accepts everything)
        // So if impl requires `true`, it subsumes any trait requires
        (Expr::Bool(true), _) if is_requires => true,
        // If trait requires `true` but impl requires something else, impl is stronger (not subsumed)
        (_, Expr::Bool(true)) if is_requires => false,

        // For ensures: `false` is the strongest postcondition (guarantees nothing, but if it holds, anything follows)
        // Actually, `false` as an ensures means the method never returns normally
        // If impl ensures `false`, it subsumes any trait ensures (stronger guarantee: never returns)
        (Expr::Bool(false), _) if !is_requires => true,
        // If trait ensures `false` but impl ensures something else, impl is weaker (not subsumed)
        (_, Expr::Bool(false)) if !is_requires => false,

        // For requires: if impl requires `false`, it's stronger (accepts nothing)
        // This does NOT subsume a trait requires that accepts more
        (Expr::Bool(false), _) if is_requires => false,
        // If trait requires `false` but impl requires `true`, impl is weaker (subsumed)
        (Expr::Bool(false), Expr::Bool(true)) if is_requires => true,

        // For ensures: if impl ensures `true`, it's weaker (guarantees less)
        // This does NOT subsume a trait ensures that guarantees more
        (_, Expr::Bool(true)) if !is_requires => false,
        // If trait ensures `true` (no guarantee), any impl ensures subsumes it
        (Expr::Bool(true), _) if !is_requires => true,

        // Handle inequality comparisons: x >= a vs x >= b
        // For requires: x >= a subsumes x >= b if a <= b (weaker precondition)
        // For ensures: x >= a subsumes x >= b if a >= b (stronger postcondition)
        (
            Expr::Binary(op1, left1, right1),
            Expr::Binary(op2, left2, right2),
        ) if op1 == op2 && left1 == left2 => {
            // Same operator and left operand, compare right operands
            // Extract integer values, handling negative numbers (Unary(Neg, Int(n)))
            let extract_int = |e: &Expr| -> Option<i64> {
                match e {
                    Expr::Int(n) => Some(*n),
                    Expr::Unary(UnaryOp::Neg, inner) => {
                        if let Expr::Int(n) = &**inner {
                            Some(-n)
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            };

            if let (Some(a), Some(b)) = (extract_int(right1), extract_int(right2)) {
                match op1 {
                    BinaryOp::Gte => {
                        // x >= a vs x >= b
                        if is_requires {
                            // For requires: impl's x >= b should be weaker, so b <= a
                            b <= a
                        } else {
                            // For ensures: impl's x >= b should be stronger, so b >= a
                            b >= a
                        }
                    }
                    BinaryOp::Lte => {
                        // x <= a vs x <= b
                        if is_requires {
                            // For requires: impl's x <= b should be weaker, so b >= a
                            b >= a
                        } else {
                            // For ensures: impl's x <= b should be stronger, so b <= a
                            b <= a
                        }
                    }
                    BinaryOp::Gt => {
                        // x > a vs x > b
                        if is_requires {
                            // For requires: impl's x > b should be weaker, so b < a
                            b < a
                        } else {
                            // For ensures: impl's x > b should be stronger, so b > a
                            b > a
                        }
                    }
                    BinaryOp::Lt => {
                        // x < a vs x < b
                        if is_requires {
                            // For requires: impl's x < b should be weaker, so b > a
                            b > a
                        } else {
                            // For ensures: impl's x < b should be stronger, so b < a
                            b < a
                        }
                    }
                    _ => false,
                }
            } else {
                false
            }
        }

        _ => false,
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct StructInfo {
    pub module: Option<String>,
    pub fields: Vec<FieldInfo>,
    pub line: usize,
    pub col: usize,
    /// L4b: visibility modifier
    pub visibility: Visibility,
    /// L5b: declared with `actor` — spawnable into independent instances.
    pub is_actor: bool,
    /// L4a: type parameters with bounds for generic structs
    pub ty_params: Vec<TyParam>,
    /// I6: declared with `extern struct` — C layout, passed by value / by
    /// pointer (`out`) across the C boundary; fields restricted to C scalars,
    /// handles, and nested extern structs.
    pub repr_c: bool,
    /// I6: the C `sizeof` equivalent for repr_c structs (bytes), used by
    /// codegen to pick register-vs-memory passing on the Windows x64 ABI.
    pub c_size: usize,
    /// I6: the C alignment of the repr_c struct (its largest field alignment).
    pub c_align: usize,
}

#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub name: String,
    pub ty: RType,
    pub mutable: bool,
    /// L4b: visibility modifier (semantic check data; not consulted by codegen)
    #[allow(dead_code)]
    pub visibility: Visibility,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct StateInfo {
    pub variants: Vec<String>,
    pub line: usize,
    pub col: usize,
}

/// L7: a user-defined enum declaration. Variants may carry payload fields
/// (slot-encoded alongside the discriminant in codegen).
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct EnumInfo {
    pub variants: Vec<EnumVariantInfo>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct EnumVariantInfo {
    pub name: String,
    pub fields: Vec<RType>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct MethodInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub ret_ty: Option<RType>,
    pub requires: bool,
    pub ensures: bool,
    pub is_state_gated: bool,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
#[derive(PartialEq)]
pub struct ParamInfo {
    pub name: String,
    pub ty: RType,
    pub is_mut: bool,
    /// I3: `out` parameter — the C callee writes through it (`T*`).
    pub is_out: bool,
}

/// L4a: a declared trait. Methods keep their raw signature AST so a generic
/// trait (`trait Sink[T]`) can be type-substituted per concrete `impl Sink[Int]`.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct TraitInfo {
    pub ty_params: Vec<TyParam>,
    pub methods: Vec<Method>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct ExternFnInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub ret_ty: Option<RType>,
    pub line: usize,
    pub col: usize,
}

/// I8: a registered `export fn`. Params/ret are validated to be C-marshalable
/// scalars at collect time.
#[derive(Debug, Clone)]
#[derive(PartialEq)]
#[allow(dead_code)]
pub struct ExportFnInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub ret_ty: Option<RType>,
    pub line: usize,
    pub col: usize,
}

#[derive(Clone)]
pub struct Analyzer {
    pub diagnostics: Vec<Diag>,
    pub checks: usize,
    structs: HashMap<String, StructInfo>,
    states: HashMap<String, StateInfo>,
    enums: HashMap<String, EnumInfo>,
    methods: HashMap<String, Vec<MethodInfo>>,
    traits: HashMap<String, TraitInfo>,
    /// L4a: tracks which types implement which traits (for bound checking).
    /// Key: trait name, Value: list of type names that implement it.
    trait_impls: HashMap<String, Vec<String>>,
    impl_gates: HashMap<String, Option<String>>,
    on_handlers: HashMap<String, Vec<RType>>,
    /// L5b: events whose `on` handler is declared inside an actor impl — these
    /// are actor *messages* delivered via `send(handle, Event(...))` to the
    /// targeted instance. Map: event name -> actor struct name.
    message_events: HashMap<String, String>,
    modules: Vec<String>,
    imports: Vec<String>,
    consts: HashMap<String, RType>,
    const_values: HashMap<String, Expr>,
    globals: HashMap<String, Var>,
    extern_fns: HashMap<String, ExternFnInfo>,
    export_fns: HashMap<String, ExportFnInfo>,
    /// L4b: the module whose items are being checked (set while collecting and
    /// while checking bodies; `None` = the root module). Drives visibility.
    cur_module: Option<String>,
    cur_ret: Option<RType>,
    cur_pos: (usize, usize),
    current_gate: Option<String>,
    cur_node: Option<NodeId>,
    /// The impl target type, used to resolve `Self` in closure annotations
    /// and to type closure bodies checked from `check_expr_inner`.
    cur_target: RType,
    /// L8: while checking a block-bodied lambda with no `-> Ret` annotation,
    /// this accumulates the type of the first `return <expr>` so the closure's
    /// `Func` return type can be inferred (e.g. a curried closure returning a
    /// closure). None when not inferring.
    inferred_lambda_ret: Option<RType>,
    /// I3: out-arg bindings collected while checking a statement's
    /// expressions; drained into the statement's scope at the end of
    /// `check_stmt` so `sqlite3_open(path, out db)` makes `db` visible to the
    /// following statements.
    out_bindings: Vec<(String, RType)>,
    threads: u32,
    /// R-5.3: addresses of value expressions that must be promoted
    /// (deep-copied out of the active region) before the store. Keyed by
    /// `Expr::addr` because NodeIds repeat across separately parsed files.
    pub region_promotions: HashSet<usize>,
    /// R-5.3: addresses of call arguments that must be promoted before the
    /// callee stores them (e.g. `out.append(s)`).
    pub region_arg_promotions: HashSet<usize>,
    /// The return type of the method whose region tree is being checked, for
    /// `?` payload policy. Saved/restored around nested regions.
    region_ret: Option<RType>,
    /// Region statements currently being type-checked: the taint walk runs
    /// once per outermost region tree, so nested regions skip their own.
    region_stmt_depth: usize,
    /// Return type of the function whose expression is being checked, so
    /// `return` inside a block expression targets the enclosing function.
    expr_ret_ty: Option<RType>,
}

#[derive(Debug, Clone)]
pub struct Var {
    pub ty: RType,
    pub mutable: bool,
}

#[derive(Debug, Clone)]
struct Scope {
    vars: HashMap<String, Var>,
    parent: Option<Box<Scope>>,
}

impl Scope {
    fn new(parent: Option<Box<Scope>>) -> Self {
        Self { vars: HashMap::new(), parent }
    }

    fn push(&mut self, name: String, ty: RType, mutable: bool) {
        self.vars.insert(name, Var { ty, mutable });
    }

    fn lookup(&self, name: &str) -> Option<&Var> {
        if let Some(v) = self.vars.get(name) {
            Some(v)
        } else {
            self.parent.as_deref().and_then(|p| p.lookup(name))
        }
    }
}

/// R-5.2: taint state for the escape checker of one `region` block. A value
/// created inside the region may point into its arena; a name is tainted
/// while its current value may do so. Branch and nested-region bodies clone
/// the state, so sibling arms never see each other's taint.
#[derive(Clone, Default)]
struct RegionState {
    /// Names bound inside the region.
    locals: Vec<String>,
    /// Names whose current value may point into the region.
    tainted: Vec<String>,
}

impl RegionState {
    fn set_tainted(&mut self, name: &str, tainted: bool) {
        if tainted {
            if !self.tainted.iter().any(|n| n == name) {
                self.tainted.push(name.to_string());
            }
        } else {
            self.tainted.retain(|n| n != name);
        }
    }

    fn declare(&mut self, name: &str, tainted: bool) {
        if !self.locals.iter().any(|n| n == name) {
            self.locals.push(name.to_string());
        }
        self.set_tainted(name, tainted);
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.iter().any(|n| n == name)
    }

    fn is_tainted(&self, name: &str) -> bool {
        self.tainted.iter().any(|n| n == name)
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
            checks: 0,
            structs: HashMap::new(),
            states: HashMap::new(),
            enums: HashMap::new(),
            methods: HashMap::new(),
            traits: HashMap::new(),
            trait_impls: HashMap::new(),
            impl_gates: HashMap::new(),
            on_handlers: HashMap::new(),
            message_events: HashMap::new(),
            modules: Vec::new(),
            imports: Vec::new(),
            consts: HashMap::new(),
            const_values: HashMap::new(),
            globals: HashMap::new(),
            extern_fns: HashMap::new(),
            export_fns: HashMap::new(),
            cur_module: None,
            cur_ret: None,
            cur_pos: (0, 0),
            current_gate: None,
            cur_node: None,
            cur_target: RType::Any,
            inferred_lambda_ret: None,
            out_bindings: Vec::new(),
            threads: 1,
            region_promotions: HashSet::new(),
            region_arg_promotions: HashSet::new(),
            region_ret: None,
            region_stmt_depth: 0,
            expr_ret_ty: None,
        }
    }

    pub fn set_threads(&mut self, n: u32) {
        self.threads = if n == 0 { 1 } else { n };
    }

    pub fn structs(&self) -> &HashMap<String, StructInfo> {
        &self.structs
    }

    #[allow(dead_code)]
    pub fn methods(&self) -> &HashMap<String, Vec<MethodInfo>> {
        &self.methods
    }

    pub fn states(&self) -> &HashMap<String, StateInfo> {
        &self.states
    }

    pub fn enums(&self) -> &HashMap<String, EnumInfo> {
        &self.enums
    }

    pub fn globals(&self) -> &HashMap<String, Var> {
        &self.globals
    }

    pub fn impl_gates(&self) -> &HashMap<String, Option<String>> {
        &self.impl_gates
    }

    pub fn extern_fns(&self) -> &HashMap<String, ExternFnInfo> {
        &self.extern_fns
    }

    pub fn export_fns(&self) -> &HashMap<String, ExportFnInfo> {
        &self.export_fns
    }

    pub fn traits(&self) -> &HashMap<String, TraitInfo> {
        &self.traits
    }

    pub fn trait_impls(&self) -> &HashMap<String, Vec<String>> {
        &self.trait_impls
    }

    /// Return type of a method on a named struct type (L8e: iterator protocol
    /// lookup — a `next` method returning `Option[T]` makes a type loopable).
    pub fn method_ret(&self, struct_name: &str, method: &str) -> Option<RType> {
        self.methods
            .get(struct_name)
            .and_then(|ms| ms.iter().find(|m| m.name == method))
            .and_then(|m| m.ret_ty.clone())
    }

    pub fn check_program(&mut self, program: &Program) {
        self.collect(program);
        self.collect_event_handlers(program);
        self.check_c_structs();
        self.check_imports();
        self.check_bodies(program);
        self.checks = program.items.len() + self.methods.values().map(|v| v.len()).sum::<usize>();
    }

    /// Register `on Event(...)` payload signatures (first declaration wins).
    fn collect_event_handlers(&mut self, program: &Program) {
        for item in &program.items {
            let Item::Impl(im) = item else { continue };
            let target_ty = RType::Named(im.target.clone());
            let handler_scope_is_actor =
                self.structs.get(&im.target).map(|s| s.is_actor).unwrap_or(false);
            for m in &im.methods {
                for stmt in &m.body {
                    let Stmt::On(o) = stmt else { continue };
                    let Some(name) = event_expr_name(&o.event) else { continue };
                    let tys: Vec<RType> = o
                        .params
                        .iter()
                        .map(|p| RType::from_ast(&p.ty, &target_ty))
                        .collect();
                    // L5b: an on-handler in an actor impl captures the targeted
                    // instance as `self`, so the event becomes an actor message
                    // delivered via `send(handle, Event(...))`.
                    if handler_scope_is_actor {
                        match self.message_events.get(&name) {
                            Some(other) if *other != im.target => {
                                self.diagnostics.push(Diag::new(
                                    "event",
                                    format!(
                                        "'{}' is a message of actor '{}', cannot also be a message of '{}'",
                                        name, other, im.target
                                    ),
                                    o.line,
                                    o.col,
                                    Some(o.id),
                                ));
                            }
                            Some(_) | None => {
                                self.message_events.insert(name.clone(), im.target.clone());
                            }
                        }
                    }
                    match self.on_handlers.get(&name) {
                        None => {
                            self.on_handlers.insert(name, tys);
                        }
                        Some(existing) if *existing != tys => {
                            self.diagnostics.push(Diag::new(
                                "event",
                                format!(
                                    "'{}' has conflicting on-handler payloads ({:?} vs {:?})",
                                    name, existing, tys
                                ),
                                o.line,
                                o.col,
                                Some(o.id),
                            ));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn is_actor(&self, name: &str) -> bool {
        self.structs.get(name).map(|s| s.is_actor).unwrap_or(false)
    }

    fn collect(&mut self, program: &Program) {
        let mut cur_module: Option<String> = None;
        for item in &program.items {
            match item {
                Item::ModuleTag(m) => {
                    self.modules.push(m.name.clone());
                    cur_module = Some(m.name.clone());
                }
                Item::Import(i) => self.imports.push(i.module.clone()),
                Item::Struct(s) => self.collect_struct(s, cur_module.clone()),
                Item::State(s) => self.collect_state(s),
                Item::Enum(e) => self.collect_enum(e),
                Item::Impl(im) => self.collect_impl(im),
                Item::Trait(t) => self.collect_trait(t),
                Item::Const(c) => self.collect_const(c),
                Item::Global(g) => self.collect_global(g),
                Item::ExternFn(e) => self.collect_extern_fn(e),
                Item::ExportFn(e) => self.collect_export_fn(e),
            }
        }
    }

    fn collect_const(&mut self, c: &ConstDef) {
        let inferred = match &c.value {
            Expr::Int(_) => RType::Int,
            Expr::Float(_) => RType::Float,
            Expr::Str(_) => RType::Str,
            Expr::Bool(_) => RType::Bool,
            _ => {
                self.err("type", format!("const '{}' must be initialised with a literal", c.name), c.line, c.col);
                RType::Any
            }
        };
        let ty = match &c.ty {
            Some(t) => {
                let ann = RType::from_ast(t, &RType::Any);
                if inferred != RType::Any && ann != inferred {
                    self.err("type", format!("const '{}' declared as {:?} but initialised with {:?}", c.name, ann, inferred), c.line, c.col);
                }
                ann
            }
            None => inferred,
        };
        if let Some(existing_ty) = self.consts.get(&c.name) {
            let existing_val = self.const_values.get(&c.name);
            if *existing_ty != ty || existing_val != Some(&c.value) {
                self.err("name", format!("const '{}' is defined twice", c.name), c.line, c.col);
            }
            // identical: accept silently (idempotent re-declaration)
            return;
        }
        self.consts.insert(c.name.clone(), ty);
        self.const_values.insert(c.name.clone(), c.value.clone());
    }

    fn collect_global(&mut self, g: &GlobalDef) {
        if g.mutable && self.threads > 1 {
            self.err(
                "threading",
                format!(
                    "mutable global '{}' is not allowed in threaded builds (--threads > 1); \
                     use a SharedList/SharedMap or actor state instead",
                    g.name
                ),
                g.line,
                g.col,
            );
        }
        // Type inference from initializer if it is a literal, otherwise
        // require an annotation.
        let inferred = match &g.value {
            Some(Expr::Int(_)) => Some(RType::Int),
            Some(Expr::Float(_)) => Some(RType::Float),
            Some(Expr::Str(_)) => Some(RType::Str),
            Some(Expr::Bool(_)) => Some(RType::Bool),
            _ => None,
        };
        let ty = match &g.ty {
            Some(t) => {
                let ann = RType::from_ast(t, &RType::Any);
                if let Some(inf) = inferred {
                    if ann != inf {
                        self.err("type", format!("global '{}' declared as {:?} but initialised with {:?}", g.name, ann, inf), g.line, g.col);
                    }
                }
                ann
            }
            None => match inferred {
                Some(t) => t,
                None => {
                    self.err("type", format!("global '{}' needs a type annotation", g.name), g.line, g.col);
                    RType::Any
                }
            },
        };
        if g.value.is_none() && g.ty.is_none() {
            self.err("type", format!("global '{}' needs an initialiser or type", g.name), g.line, g.col);
        }
        if let Some(v) = &g.value {
            let sc = Scope::new(None);
            self.check_expr_inner(v, &sc);
        }
        if let Some(existing) = self.globals.get(&g.name) {
            if existing.ty != ty || existing.mutable != g.mutable {
                self.err("name", format!("global '{}' is redeclared with a different type", g.name), g.line, g.col);
            }
            return;
        }
        if self.consts.contains_key(&g.name) {
            self.err("name", format!("global '{}' collides with const '{}'", g.name, g.name), g.line, g.col);
            return;
        }
        self.globals.insert(g.name.clone(), Var { ty, mutable: g.mutable });
    }

    fn collect_extern_fn(&mut self, e: &ExternFnDef) {
        // I3: `out` params must be written by a C callee through a slot of a
        // width-matched scalar, a Str, a handle, or (I6) a C-layout extern
        // struct — the types whose codegen slot has a known size.
        for p in e.params.iter().filter(|p| p.is_out) {
            let rt = RType::from_ast(&p.ty, &RType::Any);
            let c_struct = matches!(&rt, RType::Named(n) if self.structs.get(n).map(|s| s.repr_c).unwrap_or(false));
            let ok = matches!(rt, RType::Handle(_) | RType::Str)
                || (is_abi_scalar(&rt) && rt != RType::Empty)
                || c_struct;
            if !ok {
                self.err(
                    "type",
                    format!(
                        "out param '{}' must be a scalar, Str, a Handle tag, or a declared extern struct, got {:?}",
                        p.name, rt
                    ),
                    e.line,
                    e.col,
                );
            }
        }
        // I5: a `fn(...) -> R` param is a C callback pointer. Only C-ABI
        // scalar / Str shapes are marshaled by the generated trampoline.
        for p in e.params.iter().filter(|p| !p.is_out) {
            if let RType::Func(dp, dr) = RType::from_ast(&p.ty, &RType::Any) {
                for it in &dp {
                    if !is_abi_scalar(it) && *it != RType::Str {
                        self.err(
                            "type",
                            format!(
                                "callback param '{}': C callback parameter types must be scalars (Int, Float, Bool, i8..u64, f32) or Str, got {:?}",
                                p.name, it
                            ),
                            e.line,
                            e.col,
                        );
                    }
                }
                let dret = dr.as_ref();
                if !is_abi_scalar(dret) && *dret != RType::Str && *dret != RType::Empty {
                    self.err(
                        "type",
                        format!(
                            "callback param '{}': C callback return must be a scalar, Str, or Empty, got {:?}",
                            p.name, dret
                        ),
                        e.line,
                        e.col,
                    );
                }
            }
        }
        let params: Vec<ParamInfo> = e
            .params
            .iter()
            .map(|p| ParamInfo {
                name: p.name.clone(),
                ty: RType::from_ast(&p.ty, &RType::Any),
                is_mut: p.is_mut,
                is_out: p.is_out,
            })
            .collect();
        let ret_ty = e.ret_ty.as_ref().map(|t| RType::from_ast(t, &RType::Any));
        // I9: a C-layout extern struct may return by value — the aggregate ABI
        // (returned in registers when the platform's classification fits, else
        // through a hidden struct-return pointer the callee fills). Non-C Aegis
        // structs stay `out`-typed because their layout is compiler-defined,
        // not C's.
        if let Some(RType::Named(n)) = &ret_ty {
            if self.structs.contains_key(n)
                && !self.structs.get(n).map(|s| s.repr_c).unwrap_or(false)
            {
                self.err(
                    "type",
                    format!(
                        "extern fn '{}' may return only a C-layout extern struct by value, got '{}'; use an 'out {}' param",
                        e.name, n, n
                    ),
                    e.line,
                    e.col,
                );
            }
        }
        
        if let Some(existing) = self.extern_fns.get(&e.name) {
            let new_info = ExternFnInfo {
                name: e.name.clone(),
                params: params.clone(),
                ret_ty: ret_ty.clone(),
                line: e.line,
                col: e.col,
            };
            if existing.params != new_info.params || existing.ret_ty != new_info.ret_ty {
                self.err("name", format!("extern fn '{}' is redeclared with a different signature", e.name), e.line, e.col);
            }
            // identical signature: accept silently (idempotent re-declaration)
            return;
        }
        self.extern_fns.insert(e.name.clone(), ExternFnInfo {
            name: e.name.clone(),
            params,
            ret_ty,
            line: e.line,
            col: e.col,
        });
    }

    /// I8: register an `export fn` — an exact-symbol C function the embedding
    /// host links against. Params and returns are restricted to scalar types
    /// with a defined C ABI; strings, aggregates and results are deferred.
    fn collect_export_fn(&mut self, e: &ExportFnDef) {
        for p in &e.params {
            if p.is_out {
                self.err(
                    "type",
                    format!(
                        "export fn '{}' param '{}' cannot be an out param (export ABI is scalar-only)",
                        e.name, p.name
                    ),
                    e.line,
                    e.col,
                );
            }
        }
        let params: Vec<ParamInfo> = e
            .params
            .iter()
            .map(|p| ParamInfo {
                name: p.name.clone(),
                ty: RType::from_ast(&p.ty, &RType::Any),
                is_mut: p.is_mut,
                is_out: p.is_out,
            })
            .collect();
        let ret_ty = e.ret_ty.as_ref().map(|t| RType::from_ast(t, &RType::Any));
        for p in &params {
            if !is_abi_scalar(&p.ty) {
                self.err(
                    "type",
                    format!(
                        "export fn '{}' param '{}' must be a C-marshalable scalar (Int, Float, Bool, i8..u64, f32), got {:?}",
                        e.name, p.name, p.ty
                    ),
                    e.line,
                    e.col,
                );
            }
        }
        if let Some(rt) = &ret_ty {
            if rt != &RType::Empty && !is_abi_scalar(rt) {
                self.err(
                    "type",
                    format!(
                        "export fn '{}' must return a C-marshalable scalar (Int, Float, Bool, i8..u64, f32), got {:?}",
                        e.name, rt
                    ),
                    e.line,
                    e.col,
                );
            }
        }
        if let Some(existing) = self.export_fns.get(&e.name) {
            // build comparison from current params/ret_ty
            let new_params = params.clone();
            let new_ret = ret_ty.clone();
            if existing.params != new_params || existing.ret_ty != new_ret {
                self.err("name", format!("export fn '{}' is redeclared with a different signature", e.name), e.line, e.col);
            }
            return;
        }
        if self.extern_fns.contains_key(&e.name) {
            self.err(
                "name",
                format!("export fn '{}' collides with extern fn '{}'", e.name, e.name),
                e.line,
                e.col,
            );
        }
        self.export_fns.insert(e.name.clone(), ExportFnInfo {
            name: e.name.clone(),
            params,
            ret_ty,
            line: e.line,
            col: e.col,
        });
    }

    fn collect_struct(&mut self, s: &StructDef, module: Option<String>) {
        // I6: `extern struct` fields are raw C data — no mutability or
        // visibility modifiers, so the layout stays a clean `repr(C)` shape.
        if s.repr_c {
            for f in &s.fields {
                if f.mutable || f.visibility != Visibility::Private {
                    self.err(
                        "type",
                        format!(
                            "extern struct field '{}' of '{}' may not be 'mut' or 'pub'",
                            f.name, s.name
                        ),
                        s.line,
                        s.col,
                    );
                }
            }
        }
        let fields: Vec<FieldInfo> = s
            .fields
            .iter()
            .map(|f| FieldInfo {
                name: f.name.clone(),
                ty: RType::from_ast(&f.ty, &RType::Named(s.name.clone())),
                // I6: C struct fields are raw C memory — always writable (the
                // receiver still needs `mut`), always visible (they declare the
                // C ABI, not an API surface).
                mutable: f.mutable || s.repr_c,
                visibility: if s.repr_c {
                    Visibility::Public
                } else {
                    f.visibility.clone()
                },
            })
            .collect();
        self.structs.insert(
            s.name.clone(),
            StructInfo { 
                module,
                fields, 
                line: s.line, 
                col: s.col,
                visibility: s.visibility.clone(),
                is_actor: s.is_actor,
                ty_params: s.ty_params.clone(),
                repr_c: s.repr_c,
                c_size: 0,
                c_align: 8,
            },
        );
    }

    /// I6: C field size and alignment for the allowed field set (no `long`
    /// surprises: `Int` is the C `int64_t` width).
    fn c_type_align(&self, ty: &RType) -> usize {
        match ty {
            RType::Bool | RType::I8 | RType::U8 => 1,
            RType::I16 | RType::U16 => 2,
            RType::F32 | RType::I32 | RType::U32 => 4,
            RType::Int | RType::Float | RType::U64 | RType::Handle(_) => 8,
            RType::Named(n) => self.structs.get(n).map(|s| s.c_align).unwrap_or(8),
            _ => 8,
        }
    }

    fn c_type_size(&self, ty: &RType) -> usize {
        match ty {
            RType::Bool | RType::I8 | RType::U8 => 1,
            RType::I16 | RType::U16 => 2,
            RType::F32 | RType::I32 | RType::U32 => 4,
            RType::Int | RType::Float | RType::U64 | RType::Handle(_) => 8,
            RType::Named(n) => self.structs.get(n).map(|s| s.c_size).unwrap_or(8),
            _ => 8,
        }
    }

    /// I6: field types of C-layout structs are limited to C scalars, handles,
    /// and nested extern structs. Runs after `collect` so nested extern
    /// structs form a closed set. Reported at the struct declaration. Also
    /// computes the C `sizeof`/alignment for the layout-driven ABI decisions.
    fn check_c_structs(&mut self) {
        let decls: Vec<(String, usize, usize, Vec<(String, RType)>)> = self
            .structs
            .iter()
            .filter(|(_, s)| s.repr_c)
            .map(|(n, s)| {
                let fields = s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect();
                (n.clone(), s.line, s.col, fields)
            })
            .collect();
        for (name, line, col, fields) in decls {
            for (fname, fty) in &fields {
                let ok = match fty {
                    RType::Named(n) => self.structs.get(n).map(|s| s.repr_c).unwrap_or(false),
                    other => is_abi_scalar(other) || matches!(other, RType::Handle(_)),
                };
                if !ok {
                    self.err(
                        "type",
                        format!(
                            "extern struct field '{}' of '{}' must be a C scalar (Int, Float, Bool, i8..u64, f32), Handle, or nested extern struct, got {:?}",
                            fname, name, fty
                        ),
                        line,
                        col,
                    );
                }
            }
            // C layout: each field at its alignment, total rounded up to the
            // struct alignment (largest field alignment). HashMap order is not
            // source order, so sizes for nested structs can arrive late; the
            // fixpoint loop below converges in at most depth+1 passes.
            let mut offset = 0usize;
            let mut max_align = 1usize;
            for (_, fty) in &fields {
                let a = self.c_type_align(fty);
                let sz = self.c_type_size(fty);
                offset = (offset + a - 1) / a * a + sz;
                if a > max_align {
                    max_align = a;
                }
            }
            let c_size = (offset + max_align - 1) / max_align * max_align;
            if let Some(s) = self.structs.get_mut(&name) {
                s.c_size = c_size;
                s.c_align = max_align;
            }
        }
        // Nested extern structs may have been sized late; recompute until the
        // sizes stop changing (bounded by nesting depth).
        for _ in 0..self.structs.len() {
            let pending: Vec<(String, Vec<(String, RType)>)> = self
                .structs
                .iter()
                .filter(|(_, s)| s.repr_c)
                .map(|(n, s)| (n.clone(), s.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect()))
                .collect();
            let mut changed = false;
            for (name, fields) in pending {
                let mut offset = 0usize;
                let mut max_align = 1usize;
                for (_, fty) in &fields {
                    let a = self.c_type_align(fty);
                    let sz = self.c_type_size(fty);
                    offset = (offset + a - 1) / a * a + sz;
                    if a > max_align {
                        max_align = a;
                    }
                }
                let c_size = (offset + max_align - 1) / max_align * max_align;
                if let Some(s) = self.structs.get_mut(&name) {
                    if s.c_size != c_size || s.c_align != max_align {
                        s.c_size = c_size;
                        s.c_align = max_align;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn collect_state(&mut self, s: &StateDef) {
        self.states.insert(
            s.name.clone(),
            StateInfo { variants: s.variants.clone(), line: s.line, col: s.col },
        );
    }

    /// L7: record a user enum. Variant field types are resolved against the
    /// impl target placeholder (Self resolves to the enum's own name).
    fn collect_enum(&mut self, e: &EnumDef) {
        if self.enums.contains_key(&e.name) {
            self.diagnostics.push(Diag::new(
                "name",
                format!("enum '{}' is defined twice", e.name),
                e.line,
                e.col,
                None,
            ));
        }
        let self_ty = RType::Named(e.name.clone());
        let variants = e
            .variants
            .iter()
            .map(|v| EnumVariantInfo {
                name: v.name.clone(),
                fields: v.fields.iter().map(|t| RType::from_ast(t, &self_ty)).collect(),
            })
            .collect();
        self.enums.insert(
            e.name.clone(),
            EnumInfo { variants, line: e.line, col: e.col },
        );
    }

    fn collect_trait(&mut self, t: &TraitDef) {
        if self.traits.contains_key(&t.name) {
            self.diagnostics.push(Diag::new(
                "name",
                format!("trait '{}' is defined twice", t.name),
                t.line,
                t.col,
                None,
            ));
        }
        self.traits.insert(
            t.name.clone(),
            TraitInfo { ty_params: t.ty_params.clone(), methods: t.methods.clone(), line: t.line, col: t.col },
        );
    }

    fn collect_impl(&mut self, im: &ImplDef) {
        let name = im.target.clone();
        // Int/Float/String are sealed builtin types the compiler itself provides
        // methods for (the Aegis stdlib seed): `self` is a scalar/by-value value,
        // erased to an i64 slot on the C ABI. Any other target must be a struct.
        if self.confirm_impl_target(im).is_err() {
            return;
        }
        self.impl_gates
            .entry(name.clone())
            .or_insert_with(|| im.state.clone());
        let target_ty = builtin_impl_rt(&name).unwrap_or_else(|| RType::Named(name.clone()));
        let methods: Vec<MethodInfo> = im
            .methods
            .iter()
            .map(|m| {
                let params: Vec<ParamInfo> = m
                    .params
                    .iter()
                    .map(|p| {
                        if p.is_out {
                            self.err(
                                "type",
                                format!(
                                    "method param '{}' cannot be an out param (only extern fns take out params)",
                                    p.name
                                ),
                                m.line,
                                m.col,
                            );
                        }
                        ParamInfo {
                            name: p.name.clone(),
                            ty: RType::from_ast(&p.ty, &target_ty),
                            is_mut: p.is_mut,
                            is_out: false,
                        }
                    })
                    .collect();
                MethodInfo {
                    name: m.name.clone(),
                    params,
                    ret_ty: m.ret_ty.as_ref().map(|t| RType::from_ast(t, &target_ty)),
                    requires: m.requires.is_some(),
                    ensures: m.ensures.is_some(),
                    is_state_gated: im.state.is_some(),
                    line: m.line,
                    col: m.col,
                }
            })
            .collect();
        // Reject duplicate method names on the same struct ONLY when their
        // signatures differ (conflicting definitions crash codegen). Identical
        // redefinitions are allowed (the second is skipped).
        let existing: Vec<MethodInfo> = self
            .methods
            .get(&name)
            .cloned()
            .unwrap_or_default();
        for m in &methods {
            if let Some(prev) = existing.iter().find(|p| p.name == m.name) {
                if prev.params != m.params || prev.ret_ty != m.ret_ty {
                    self.err(
                        "name",
                        format!("duplicate method '{}' on type '{}' with differing signature", m.name, name),
                        m.line,
                        m.col,
                    );
                }
            }
        }
        // Skip methods that are exact duplicates of an existing one.
        let filtered: Vec<MethodInfo> = methods
            .into_iter()
            .filter(|m| {
                !existing.iter().any(|p| {
                    p.name == m.name && p.params == m.params && p.ret_ty == m.ret_ty
                })
            })
            .collect();
        self.methods.entry(name).or_default().extend(filtered);
    }

    /// L3e: target validation for `impl S { }` and `impl Trait for S { }`.
    /// Trait impls must target a declared struct (sealed builtins stay out in
    /// v1) and must conform to every method the trait declares.
    fn confirm_impl_target(&mut self, im: &ImplDef) -> Result<(), ()> {
        let name = im.target.clone();
        if let Some(tname) = &im.trait_name {
            // L4a: a generic trait impl pins the trait's type parameters with
            // concrete arguments riding in the trait name (`impl Sink[Int] for
            // Stack`). The trait definition itself is keyed by base name.
            let (trait_base, trait_args) = match crate::monomorphize::parse_generic_name(tname) {
                Some((b, a)) => (b, a),
                None => (tname.clone(), Vec::new()),
            };
            let info = match self.traits.get(&trait_base).cloned() {
                Some(i) => i,
                None => {
                    self.diagnostics.push(Diag::new(
                        "name",
                        format!("unknown trait '{}'", tname),
                        im.line,
                        im.col,
                        None,
                    ));
                    return Err(());
                }
            };
            let params = info.ty_params.len();
            if trait_args.len() != params {
                self.diagnostics.push(Diag::new(
                    "name",
                    format!(
                        "trait '{}' requires {} type argument{}, got {}",
                        tname,
                        params,
                        if params == 1 { "" } else { "s" },
                        trait_args.len()
                    ),
                    im.line,
                    im.col,
                    None,
                ));
                return Err(());
            }
            if builtin_impl_rt(&name).is_some() {
                self.diagnostics.push(Diag::new(
                    "type",
                    format!("trait impl target '{}' must be a declared struct", name),
                    im.line,
                    im.col,
                    None,
                ));
                return Err(());
            }
            if !self.structs.contains_key(&name) {
                self.diagnostics.push(Diag::new(
                    "module",
                    format!("impl target '{}' is not a declared struct", name),
                    im.line,
                    im.col,
                    None,
                ));
                return Err(());
            }
            let result = self.confirm_trait_conformance(im, tname, &trait_base, &trait_args);
            if result.is_ok() {
                // Track that this type implements this trait (for bound checking)
                self.trait_impls
                    .entry(trait_base.to_string())
                    .or_default()
                    .push(name.clone());
            }
            return result;
        }
        if builtin_impl_rt(&name).is_none() && !self.structs.contains_key(&name) {
            self.diagnostics.push(Diag::new(
                "module",
                format!("impl target '{}' is not a declared struct or sealed builtin", name),
                im.line,
                im.col,
                None,
            ));
            return Err(());
        }
        Ok(())
    }

    fn confirm_trait_conformance(
        &mut self,
        im: &ImplDef,
        tname: &str,
        trait_base: &str,
        trait_args: &[String],
    ) -> Result<(), ()> {
        let sig_ast = |params: &[Param], ret: &Option<RType>| -> String {
            let ps: Vec<String> = params
                .iter()
                .map(|p| {
                    let ty = RType::from_ast(&p.ty, &RType::Named(im.target.clone()));
                    if p.name == "self" {
                        format!("{}self", if p.is_mut { "mut " } else { "" })
                    } else {
                        format!("{}: {:?}", p.name, ty)
                    }
                })
                .collect();
            match ret {
                Some(r) => format!("({}) -> {:?}", ps.join(", "), r),
                None => format!("({})", ps.join(", ")),
            }
        };
        let info = self.traits.get(trait_base).expect("trait checked above").clone();
        // L4a: substitute the trait's free type parameters with the impl's
        // pinned arguments so its declarations can be compared against the
        // impl's already-concrete signature.
        let subst: HashMap<String, String> = info
            .ty_params
            .iter()
            .zip(trait_args.iter())
            .map(|(p, a)| (p.name.clone(), a.clone()))
            .collect();
        for tm in &info.methods {
            let Some(im_m) = im.methods.iter().find(|m| m.name == tm.name) else {
                self.diagnostics.push(Diag::new(
                    "type",
                    format!("impl of trait '{}' for '{}' is missing method '{}'", tname, im.target, tm.name),
                    tm.line,
                    tm.col,
                    None,
                ));
                continue;
            };
            let mut sig_ok = true;
            if im_m.params.len() != tm.params.len() {
                sig_ok = false;
            } else {
                for (ip, tp) in im_m.params.iter().zip(tm.params.iter()) {
                    // `self` types differ by design: a trait declares `Self`,
                    // the impl declares the concrete struct.
                    if ip.name == "self" || tp.name == "self" {
                        if ip.name != tp.name || ip.is_mut != tp.is_mut {
                            sig_ok = false;
                            break;
                        }
                        continue;
                    }
                    let i_ty = RType::from_ast(&ip.ty, &RType::Named(im.target.clone()));
                    let t_ty = RType::from_ast(
                        &crate::monomorphize::substitute_type(&tp.ty, &subst),
                        &RType::Named(im.target.clone()),
                    );
                    if i_ty != t_ty || ip.is_mut != tp.is_mut {
                        sig_ok = false;
                        break;
                    }
                }
            }
            let i_ret = im_m.ret_ty.as_ref().map(|t| RType::from_ast(t, &RType::Named(im.target.clone())));
            let t_ret = tm.ret_ty.as_ref().map(|t| {
                RType::from_ast(
                    &crate::monomorphize::substitute_type(t, &subst),
                    &RType::Named(im.target.clone()),
                )
            });
            if i_ret != t_ret {
                sig_ok = false;
            }
            if !sig_ok {
                let t_display = {
                    let ps: Vec<String> = tm
                        .params
                        .iter()
                        .map(|p| {
                            let ty = if p.name == "self" {
                                RType::Named("Self".to_string())
                            } else {
                                RType::from_ast(
                                    &crate::monomorphize::substitute_type(&p.ty, &subst),
                                    &RType::Named(im.target.clone()),
                                )
                            };
                            if p.name == "self" {
                                format!("{}self", if p.is_mut { "mut " } else { "" })
                            } else {
                                format!("{}: {:?}", p.name, ty)
                            }
                        })
                        .collect();
                    match &t_ret {
                        Some(r) => format!("({}) -> {:?}", ps.join(", "), r),
                        None => format!("({})", ps.join(", ")),
                    }
                };
                self.diagnostics.push(Diag::new(
                    "type",
                    format!(
                        "trait '{}' method '{}' signature: impl has {} but trait declares {}",
                        tname,
                        tm.name,
                        sig_ast(&im_m.params, &i_ret),
                        t_display
                    ),
                    im_m.line,
                    im_m.col,
                    None,
                ));
            }
            // L3: the trait's contracts are the behavioral spec — each impl
            // method must redeclare the requires/ensures clauses it agrees to
            // honour. The impl's contracts must subsume the trait's:
            // - requires: impl's precondition must be weaker or equal (accepts at least as many inputs)
            // - ensures: impl's postcondition must be stronger or equal (guarantees at least as much)
            if let (Some(trait_req), Some(impl_req)) = (&tm.requires, &im_m.requires) {
                if !contract_subsumes(trait_req, impl_req, true) {
                    self.diagnostics.push(Diag::new(
                        "contract",
                        format!(
                            "impl of trait '{}' method '{}' requires clause does not subsume trait's requires (impl must be weaker or equal)",
                            tname, tm.name
                        ),
                        im_m.line,
                        im_m.col,
                        None,
                    ));
                }
            } else if tm.requires.is_some() && im_m.requires.is_none() {
                self.diagnostics.push(Diag::new(
                    "contract",
                    format!(
                        "impl of trait '{}' method '{}' must declare the trait's requires contract",
                        tname, tm.name
                    ),
                    im_m.line,
                    im_m.col,
                    None,
                ));
            }
            if let (Some(trait_ens), Some(impl_ens)) = (&tm.ensures, &im_m.ensures) {
                if !contract_subsumes(trait_ens, impl_ens, false) {
                    self.diagnostics.push(Diag::new(
                        "contract",
                        format!(
                            "impl of trait '{}' method '{}' ensures clause does not subsume trait's ensures (impl must be stronger or equal)",
                            tname, tm.name
                        ),
                        im_m.line,
                        im_m.col,
                        None,
                    ));
                }
            } else if tm.ensures.is_some() && im_m.ensures.is_none() {
                self.diagnostics.push(Diag::new(
                    "contract",
                    format!(
                        "impl of trait '{}' method '{}' must declare the trait's ensures contract",
                        tname, tm.name
                    ),
                    im_m.line,
                    im_m.col,
                    None,
                ));
            }
        }
        Ok(())
    }

    fn check_imports(&mut self) {
        let missing: Vec<String> = self
            .imports
            .iter()
            .filter(|import| !self.modules.contains(import))
            .cloned()
            .collect();
        for import in missing {
            self.err("module", format!("import of unknown module '@{}'", import), 0, 0);
        }
    }

    fn check_bodies(&mut self, program: &Program) {
        let mut cur_module: Option<String> = None;
        for item in &program.items {
            match item {
                Item::ModuleTag(m) => cur_module = Some(m.name.clone()),
                Item::Impl(im) => {
                    self.cur_module = cur_module.clone();
                    let target_ty =
                        builtin_impl_rt(&im.target).unwrap_or_else(|| RType::Named(im.target.clone()));
                    for m in &im.methods {
                        self.check_method(m, &target_ty, &im.state);
                    }
                }
                Item::ExportFn(e) => {
                    self.cur_module = cur_module.clone();
                    self.check_export_fn(e);
                }
                _ => {}
            }
        }
        self.cur_module = None;
    }

    fn module_display(m: &Option<String>) -> &str {
        m.as_deref().unwrap_or("root")
    }

    /// L4b: `pub` gates a struct's use from other modules; otherwise only its
    /// own module may name/construct it. Emits the diagnosis and returns
    /// whether cross-module use is allowed.
    fn gate_struct_visibility(&mut self, name: &str) -> bool {
        let Some(info) = self.structs.get(name) else {
            return true;
        };
        if info.module == self.cur_module || info.visibility == Visibility::Public {
            return true;
        }
        self.err_at(
            "visibility",
            format!(
                "struct '{}' is private to module '{}'",
                name,
                Self::module_display(&info.module)
            ),
        );
        false
    }

    /// L4b: field reads/writes from another module require both the struct and
    /// the field to be `pub`.
    fn gate_field_visibility(&mut self, base_ty: &RType, fname: &str, f: &ResolvedField) {
        let RType::Named(sname) = base_ty else { return };
        let Some(info) = self.structs.get(sname) else { return };
        if info.module == self.cur_module {
            return;
        }
        if info.visibility != Visibility::Public {
            self.err_at(
                "visibility",
                format!(
                    "struct '{}' is private to module '{}'",
                    sname,
                    Self::module_display(&info.module)
                ),
            );
            return;
        }
        if f.visibility != Visibility::Public {
            self.err_at(
                "visibility",
                format!(
                    "field '{}' of struct '{}' is private to module '{}'",
                    fname,
                    sname,
                    Self::module_display(&info.module)
                ),
            );
        }
    }

    fn err(&mut self, category: &'static str, msg: impl Into<String>, line: usize, col: usize) {
        self.diagnostics.push(Diag::new(category, msg, line, col, self.cur_node));
    }

    fn err_at(&mut self, category: &'static str, msg: impl Into<String>) {
        let (line, col) = self.cur_pos;
        self.diagnostics.push(Diag::new(category, msg, line, col, self.cur_node));
    }

    fn check_method(&mut self, m: &Method, target: &RType, gated_state: &Option<String>) {
        let prev_gate = self.current_gate.take();
        let prev_node = self.cur_node;
        let prev_target = std::mem::replace(&mut self.cur_target, target.clone());
        self.current_gate = gated_state.clone();
        self.cur_node = Some(m.id);
        let mut scope = Scope::new(None);
        for p in &m.params {
            scope.push(p.name.clone(), RType::from_ast(&p.ty, target), p.is_mut);
        }
        let ret_ty = m.ret_ty.as_ref().map(|t| RType::from_ast(t, target));

        if let Some(req) = &m.requires {
            self.cur_pos = (m.line, m.col);
            self.check_expr(req, &mut scope, ret_ty.as_ref(), target, gated_state);
        }
        if let Some(ens) = &m.ensures {
            self.cur_pos = (m.line, m.col);
            self.check_expr(ens, &mut scope, ret_ty.as_ref(), target, gated_state);
        }
        let prev_ret = self.cur_ret.clone();
        self.cur_ret = ret_ty.clone();
        for stmt in &m.body {
            self.check_stmt(stmt, &mut scope, ret_ty.as_ref(), target, gated_state);
        }
        self.cur_ret = prev_ret;
        self.current_gate = prev_gate;
        self.cur_node = prev_node;
        self.cur_target = prev_target;
    }

    /// I8: type-check an `export fn` body. There is no `self` and no gate;
    /// params resolve in a fresh scope and the declared return type drives
    /// `return` checking, exactly like a method body.
    fn check_export_fn(&mut self, e: &ExportFnDef) {
        let prev_gate = self.current_gate.take();
        let prev_target = std::mem::replace(&mut self.cur_target, RType::Any);
        self.current_gate = None;
        let mut scope = Scope::new(None);
        for p in &e.params {
            scope.push(p.name.clone(), RType::from_ast(&p.ty, &RType::Any), p.is_mut);
        }
        let ret_ty = e.ret_ty.as_ref().map(|t| RType::from_ast(t, &RType::Any));
        let prev_ret = self.cur_ret.clone();
        self.cur_ret = ret_ty.clone();
        for stmt in &e.body {
            self.check_stmt(stmt, &mut scope, ret_ty.as_ref(), &RType::Any, &None);
        }
        self.cur_ret = prev_ret;
        self.current_gate = prev_gate;
        self.cur_target = prev_target;
    }

    fn check_stmt(
        &mut self,
        stmt: &Stmt,
        scope: &mut Scope,
        ret_ty: Option<&RType>,
        target: &RType,
        gated: &Option<String>,
    ) {
        self.cur_pos = stmt_pos(stmt);
        self.cur_node = stmt_node_id(stmt);
        match stmt {
            Stmt::Let(l) => {
                let value_ty = self.check_expr(&l.value, scope, ret_ty, target, gated);
                let decl_ty =
                    l.ty.as_ref().map(|t| RType::from_ast(t, target));
                // I2: without a declared tag a `null` local would be a handle of
                // no particular type, and so assignable to any handle.
                if decl_ty.is_none()
                    && value_ty
                        .as_ref()
                        .map_or(false, |v| *v == RType::Handle(NULL_TAG.to_string()))
                {
                    self.err(
                        "type",
                        "null needs a handle annotation: 'let h: Handle[Tag] = null'",
                        l.line,
                        l.col,
                    );
                }
                if let (Some(decl), Some(actual)) = (&decl_ty, &value_ty) {
                    if !types_compatible(decl, actual) {
                        self.err(
                            "type",
                            format!(
                                "type mismatch for '{}': declared {:?}, value is {:?}",
                                l.name, decl, actual
                            ),
                            l.line,
                            l.col,
                        );
                    }
                }
                scope.push(
                    l.name.clone(),
                    decl_ty.or(value_ty).unwrap_or(RType::Any),
                    l.mutable,
                );
            }
            Stmt::Assign(a) => {
                let target_ty = self.check_lvalue(&a.target, scope);
                let value_ty = self.check_expr(&a.value, scope, ret_ty, target, gated);
                if let (Some(t), Some(v)) = (&target_ty, &value_ty) {
                    if !types_compatible(t, v) {
                        self.err(
                            "type",
                            format!("cannot assign {:?} to target of type {:?}", v, t),
                            a.line,
                            a.col,
                        );
                    }
                }
            }
            Stmt::Return(e, _, _, _) => match (ret_ty, e) {
                (None, Some(_)) => self.err_at(
                    "type",
                    "return with a value in a method with no return type",
                ),
                (Some(ret), Some(expr)) => {
                    let ok_err = matches!(expr, Expr::Ok(_) | Expr::Err(_));
                    let opt_val = matches!(expr, Expr::Some(_) | Expr::None);
                    let t = self.check_expr(expr, scope, ret_ty, target, gated);
                    if self.inferred_lambda_ret.is_some() {
                        // A block-bodied lambda with no `-> Ret` annotation
                        // infers its return type from `return` expressions.
                        if let Some(t) = &t {
                            if !ok_err && !opt_val {
                                self.inferred_lambda_ret = Some(t.clone());
                            }
                        }
                    }
                    if let Some(t) = t {
                        let compatible = if ok_err {
                            matches!(
                                (ret, expr),
                                (RType::Result(_, _), Expr::Ok(_)) | (RType::Result(_, _), Expr::Err(_))
                            )
                        } else if opt_val {
                            matches!(ret, RType::Option(_))
                        } else {
                            types_compatible(ret, &t)
                        };
                        if !compatible {
                            let message = if ok_err && !matches!(ret, RType::Result(_, _)) {
                                format!(
                                    "return type mismatch: expected {:?}, but `ok`/`err` produces a Result",
                                    ret
                                )
                            } else if opt_val && !matches!(ret, RType::Option(_)) {
                                format!(
                                    "return type mismatch: expected {:?}, but `some`/`none` produces an Option",
                                    ret
                                )
                            } else {
                                format!("return type mismatch: expected {:?}, got {:?}", ret, t)
                            };
                            self.err_at("type", message);
                        }
                    }
                }
                _ => {}
            },
            Stmt::Emit(e) => {
                self.check_emit(&e.event, scope);
                // L5: validate delay expression if present
                if let Some(delay) = &e.delay {
                    let delay_ty = self.check_expr(delay, scope, None, target, gated);
                    if let Some(ty) = delay_ty {
                        if ty != RType::Int {
                            self.err_at(
                                "type",
                                format!("emit delay must be Int, got {:?}", ty),
                            );
                        }
                    }
                }
            }
            Stmt::On(o) => {
                let mut inner = Scope::new(Some(Box::new(scope.clone())));
                // L5b: in an actor impl, the on-handler captures the targeted
                // actor instance as a mutable `self`.
                if let RType::Named(sname) = target {
                    if self.is_actor(sname) {
                        inner.push("self".to_string(), target.clone(), true);
                    }
                }
                for p in &o.params {
                    inner.push(
                        p.name.clone(),
                        RType::from_ast(&p.ty, target),
                        p.is_mut,
                    );
                }
                let save_ret = self.cur_ret.take();
                for s in &o.body {
                    self.check_stmt(s, &mut inner, ret_ty, target, gated);
                }
                self.cur_ret = save_ret;
            }
            Stmt::Loop(l) => match &l.item {
                Some(item) => {
                    let mut inner = Scope::new(Some(Box::new(scope.clone())));
                    let elem_ty = match &l.iterable {
                        Some(Expr::Range(lo, hi)) => {
                            for e in [lo.as_ref(), hi.as_ref()] {
                                match self.check_expr(e, scope, ret_ty, target, gated) {
                                    None | Some(RType::Any) | Some(RType::Int) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("range bounds must be Int, got {:?}", other),
                                    ),
                                }
                            }
                            RType::Int
                        }
                        other => {
                            let elem = other
                                .as_ref()
                                .map(|e| self.check_expr(e, scope, ret_ty, target, gated))
                                .flatten()
                                .unwrap_or(RType::Any);
                            match elem {
                                RType::List(inner) => *inner,
                                RType::Str => RType::Str,
                                // L8e: user iteration protocol — a struct with a
                                // `next(mut self) -> Option[T]` method can be the
                                // iterable of `loop item in x`.
                                RType::Named(s) => {
                                    let next_m = self
                                        .methods
                                        .get(&s)
                                        .and_then(|ms| ms.iter().find(|m| m.name == "next"));
                                    match next_m.and_then(|m| m.ret_ty.clone()) {
                                        Some(RType::Option(t)) => *t,
                                        Some(other) => {
                                            self.err_at(
                                                "type",
                                                format!(
                                                    "loop item in requires next() to return Option[T], got {:?}",
                                                    other
                                                ),
                                            );
                                            RType::Any
                                        }
                                        None => {
                                            self.err_at(
                                                "type",
                                                format!(
                                                    "loop item in requires a List, String, or a type with a next() -> Option[T]; '{}' has no next()",
                                                    s
                                                ),
                                            );
                                            RType::Any
                                        }
                                    }
                                }
                                _ => RType::Any,
                            }
                        }
                    };
                    inner.push(item.clone(), elem_ty, false);
                    for s in &l.body {
                        self.check_stmt(s, &mut inner, ret_ty, target, gated);
                    }
                }
                None => match (&l.pair, &l.iterable) {
                    (Some((k, v)), Some(iterable)) => {
                        let (kty, vty) = self.check_pair_iterable(iterable, scope);
                        let mut inner = Scope::new(Some(Box::new(scope.clone())));
                        inner.push(k.clone(), kty, false);
                        inner.push(v.clone(), vty, false);
                        for s in &l.body {
                            self.check_stmt(s, &mut inner, ret_ty, target, gated);
                        }
                    }
                    _ => {
                        let mut inner = Scope::new(Some(Box::new(scope.clone())));
                        for s in &l.body {
                            self.check_stmt(s, &mut inner, ret_ty, target, gated);
                        }
                    }
                },
            },
            Stmt::If(f) => {
                let cond = self.check_expr(&f.condition, scope, ret_ty, target, gated);
                if let Some(cond) = cond {
                    if cond != RType::Bool && cond != RType::Any {
                        self.err(
                            "type",
                            format!("if condition must be Bool, got {:?}", cond),
                            f.line,
                            f.col,
                        );
                    }
                }
                let mut then_scope = Scope::new(Some(Box::new(scope.clone())));
                for s in &f.then_body {
                    self.check_stmt(s, &mut then_scope, ret_ty, target, gated);
                }
                if let Some(e) = &f.else_body {
                    let mut else_scope = Scope::new(Some(Box::new(scope.clone())));
                    for s in e {
                        self.check_stmt(s, &mut else_scope, ret_ty, target, gated);
                    }
                }
            }
            Stmt::Match(ms) => {
                let vt = self.check_expr(&ms.value, scope, ret_ty, target, gated);
                let mut patterns: Vec<&Expr> = Vec::new();
                for arm in &ms.arms {
                    let mut inner = Scope::new(Some(Box::new(scope.clone())));
                    for pat in arm.all_patterns() {
                        patterns.push(pat);
                        self.check_match_pattern(&vt, pat, &mut inner, ret_ty, target, gated);
                    }
                    self.check_match_guard(arm.guard.as_ref(), &mut inner, ret_ty, target, gated);
                    for s in &arm.body {
                        self.check_stmt(s, &mut inner, ret_ty, target, gated);
                    }
                }
                self.check_match_exhaustive(&vt, &patterns);
            }
            Stmt::Expr(e, _id, _line, _col) => {
                let t = self.check_expr(e, scope, ret_ty, target, gated);
                if matches!(t, Some(RType::Result(..)) | Some(RType::Option(_))) {
                    self.err_at(
                        "result",
                        "unhandled Result/Option value (must be matched, returned, or bound)",
                    );
                }
            }
            Stmt::Break | Stmt::Continue | Stmt::Transition(_) => {}
            Stmt::Region(r) => {
                let mut inner = Scope::new(Some(Box::new(scope.clone())));
                self.region_stmt_depth += 1;
                for s in &r.body {
                    self.check_stmt(s, &mut inner, ret_ty, target, gated);
                }
                let outermost = self.region_stmt_depth == 1;
                self.region_stmt_depth -= 1;
                if outermost {
                    self.check_region(&r.body, &inner, ret_ty);
                }
            }
        }
        // I3: an extern call in this statement claimed fresh locals via `out`
        // args. Bind them now so the enclosing block's *following* statements
        // can use them (a call nested in a condition/expression binds after
        // the surrounding statement, which is the documented surface).
        for (name, ty) in self.out_bindings.drain(..) {
            scope.push(name, ty, true);
        }
    }

    // ----- R-5.2: region escape checking ---------------------------------

    fn check_region(&mut self, body: &[Stmt], scope: &Scope, ret_ty: Option<&RType>) {
        let prev = std::mem::replace(&mut self.region_ret, ret_ty.cloned());
        let mut st = RegionState::default();
        self.region_stmts(body, scope, ret_ty, &mut st);
        self.region_ret = prev;
    }

    fn region_stmts(
        &mut self,
        stmts: &[Stmt],
        scope: &Scope,
        ret_ty: Option<&RType>,
        st: &mut RegionState,
    ) {
        for s in stmts {
            self.region_stmt(s, scope, ret_ty, st);
        }
    }

    /// R-5.2 v1: a region value may not escape its region. Conservative by
    /// design: every heap value created inside is tainted, and a tainted value
    /// may only reach scalar/read-only builtins. Promotion is R-5.3.
    fn region_stmt(
        &mut self,
        s: &Stmt,
        scope: &Scope,
        ret_ty: Option<&RType>,
        st: &mut RegionState,
    ) {
        let (line, col) = stmt_pos(s);
        match s {
            Stmt::Let(l) => {
                let t = self.region_may_taint(&l.value, scope, st);
                st.declare(&l.name, t);
            }
            Stmt::Assign(a) => {
                let t = self.region_may_taint(&a.value, scope, st);
                match &a.target {
                    Expr::Ident(n) if st.is_local(n) => st.set_tainted(n, t),
                    Expr::Ident(n) => {
                        let dest_ty = scope.lookup(n).map(|v| v.ty.clone());
                        let dest_heap = dest_ty
                            .as_ref()
                            .map(Self::region_heap_ty)
                            .unwrap_or(true);
                        if t && dest_heap {
                            if dest_ty
                                .as_ref()
                                .map(|t| self.region_promotable_ty(t))
                                .unwrap_or(false)
                            {
                                self.region_promotions.insert(a.value.addr());
                            } else {
                                self.err(
                                    "region",
                                    format!("region value escapes into '{}'", n),
                                    line,
                                    col,
                                );
                            }
                        }
                    }
                    Expr::Index(base, _) => {
                        if let Expr::Ident(n) = base.as_ref() {
                            if t && !st.is_local(n) {
                                self.err(
                                    "region",
                                    format!("region value escapes into container '{}'", n),
                                    line,
                                    col,
                                );
                            }
                        } else if t {
                            self.err(
                                "region",
                                "region value escapes through an assignment target",
                                line,
                                col,
                            );
                        }
                    }
                    Expr::Field(base, f) => {
                        if let Expr::Ident(n) = base.as_ref() {
                            if t && !st.is_local(n) {
                                self.err(
                                    "region",
                                    format!("region value escapes into field '{}.{}'", n, f),
                                    line,
                                    col,
                                );
                            }
                        } else if t {
                            self.err(
                                "region",
                                "region value escapes through an assignment target",
                                line,
                                col,
                            );
                        }
                    }
                    _ => {
                        if t {
                            self.err(
                                "region",
                                "region value escapes through an assignment target",
                                line,
                                col,
                            );
                        }
                    }
                }
            }
            Stmt::Return(e, _id, ..) => {
                if let Some(e) = e {
                    if self.region_may_taint(e, scope, st) {
                        let ret_heap = ret_ty.map(Self::region_heap_ty).unwrap_or(true);
                        if ret_heap {
                            if ret_ty.map(|t| self.region_promotable_ty(t)).unwrap_or(false) {
                                self.region_promotions.insert(e.addr());
                            } else {
                                self.err(
                                    "region",
                                    "region value escapes through 'return'",
                                    line,
                                    col,
                                );
                            }
                        }
                    }
                }
            }
            Stmt::Emit(em) => {
                // Event arguments follow the call-argument policy: promoted
                // when codegen can copy them, rejected otherwise.
                match &em.event {
                    Expr::Call(callee, args) => match callee.as_ref() {
                        Expr::Ident(n) => {
                            self.region_call_args(n, args, scope, st, (line, col))
                        }
                        _ => self.region_expr(&em.event, scope, st, (line, col)),
                    },
                    _ => self.region_expr(&em.event, scope, st, (line, col)),
                }
                if let Some(d) = &em.delay {
                    if self.region_may_taint(d, scope, st) {
                        if matches!(d, Expr::Ident(_)) {
                            self.region_arg_promotions.insert(d.addr());
                        } else {
                            self.err(
                                "region",
                                "region value escapes through 'emit' delay",
                                line,
                                col,
                            );
                        }
                    }
                }
            }
            Stmt::On(_) => {
                self.err(
                    "region",
                    "event handlers inside a region are not supported (the handler outlives the region)",
                    line,
                    col,
                );
            }
            Stmt::Loop(l) => {
                let it = l
                    .iterable
                    .as_ref()
                    .map(|e| self.region_may_taint(e, scope, st))
                    .unwrap_or(false);
                let mut inner = st.clone();
                if let Some(i) = &l.item {
                    inner.declare(i, it);
                }
                if let Some((k, v)) = &l.pair {
                    inner.declare(k, it);
                    inner.declare(v, it);
                }
                self.region_stmts(&l.body, scope, ret_ty, &mut inner);
            }
            Stmt::If(f) => {
                let _ = self.region_may_taint(&f.condition, scope, st);
                let mut then_st = st.clone();
                self.region_stmts(&f.then_body, scope, ret_ty, &mut then_st);
                if let Some(eb) = &f.else_body {
                    let mut else_st = st.clone();
                    self.region_stmts(eb, scope, ret_ty, &mut else_st);
                }
            }
            Stmt::Match(ms) => {
                let scrut = self.region_may_taint(&ms.value, scope, st);
                for arm in &ms.arms {
                    let mut inner = st.clone();
                    for pat in arm.all_patterns() {
                        let mut binds = Vec::new();
                        Self::region_pattern_binds(pat, &mut binds);
                        for b in binds {
                            inner.declare(&b, scrut);
                        }
                    }
                    if let Some(g) = &arm.guard {
                        let _ = self.region_may_taint(g, scope, &inner);
                    }
                    self.region_stmts(&arm.body, scope, ret_ty, &mut inner);
                }
            }
            Stmt::Expr(e, ..) => self.region_expr(e, scope, st, (line, col)),
            Stmt::Region(r) => {
                // Nested regions are flattened: the outer arena outlives the
                // inner one, so escaping the inner into the outer is fine.
                let mut inner = st.clone();
                self.region_stmts(&r.body, scope, ret_ty, &mut inner);
            }
            Stmt::Break | Stmt::Continue | Stmt::Transition(_) => {}
        }
    }

    /// Walk an expression for region-unsafe constructs and tainted call args.
    fn region_expr(&mut self, e: &Expr, scope: &Scope, st: &RegionState, pos: (usize, usize)) {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::None
            | Expr::Ident(_)
            | Expr::Out(_) => {}
            Expr::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x, _) = p {
                        self.region_expr(x, scope, st, pos);
                    }
                }
            }
            Expr::Old(x) | Expr::Unary(_, x) | Expr::TraitRef(x, _) => {
                self.region_expr(x, scope, st, pos);
            }
            Expr::Try(x) => {
                if self.region_may_taint(x, scope, st) {
                    // The error payload leaves the function: allowed when
                    // codegen can promote it by the declared error type.
                    // `?` on Option propagates `none`, which has no payload.
                    let ok = match &self.region_ret {
                        Some(RType::Option(_)) => true,
                        Some(RType::Result(_, e)) => self.region_arg_promotable_ty(e),
                        _ => false,
                    };
                    if !ok {
                        self.err("region", "region value escapes through '?'", pos.0, pos.1);
                    }
                }
                self.region_expr(x, scope, st, pos);
            }
            Expr::Ok(p) | Expr::Err(p) | Expr::Some(p) => {
                if let Some(x) = p {
                    self.region_expr(x, scope, st, pos);
                }
            }
            Expr::Binary(_, a, b) | Expr::Range(a, b) | Expr::Index(a, b) => {
                self.region_expr(a, scope, st, pos);
                self.region_expr(b, scope, st, pos);
            }
            Expr::Field(b, _) => self.region_expr(b, scope, st, pos),
            Expr::Call(c, args) => {
                let name = match c.as_ref() {
                    Expr::Ident(n) => n.rsplit("::").next().unwrap_or(n).to_string(),
                    _ => String::new(),
                };
                self.region_call_args(&name, args, scope, st, pos);
                self.region_expr(c, scope, st, pos);
                for a in args {
                    self.region_expr(a, scope, st, pos);
                }
            }
            Expr::MethodCall(base, name, args) => {
                self.region_call_args(name, args, scope, st, pos);
                self.region_expr(base, scope, st, pos);
                for a in args {
                    self.region_expr(a, scope, st, pos);
                }
            }
            Expr::StructInit(_, fields) => {
                for (_, x) in fields {
                    self.region_expr(x, scope, st, pos);
                }
            }
            Expr::List(items) => {
                for x in items {
                    self.region_expr(x, scope, st, pos);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    self.region_expr(k, scope, st, pos);
                    self.region_expr(v, scope, st, pos);
                }
            }
            Expr::Spawn(x) => {
                self.region_expr(x, scope, st, pos);
                self.err(
                    "region",
                    "'spawn' inside a region is not supported (actor state outlives the region)",
                    pos.0,
                    pos.1,
                );
            }
            Expr::Lambda(l) => {
                self.err(
                    "region",
                    "closures inside a region are not supported yet",
                    l.line,
                    l.col,
                );
            }
            Expr::Match(me) => {
                self.region_expr(&me.value, scope, st, pos);
                let scrut = self.region_may_taint(&me.value, scope, st);
                for arm in &me.arms {
                    let mut inner = st.clone();
                    for pat in arm.all_patterns() {
                        let mut binds = Vec::new();
                        Self::region_pattern_binds(pat, &mut binds);
                        for b in binds {
                            inner.declare(&b, scrut);
                        }
                    }
                    if let Some(g) = &arm.guard {
                        self.region_expr(g, scope, &inner, pos);
                    }
                    self.region_expr(&arm.body, scope, &inner, pos);
                }
            }
            Expr::Block(b) => {
                let mut inner = st.clone();
                let ret = self.region_ret.clone();
                self.region_stmts(&b.stmts, scope, ret.as_ref(), &mut inner);
            }
            Expr::If(i) => {
                self.region_expr(&i.condition, scope, st, pos);
                for branch in [&i.then_body, &i.else_body] {
                    let mut inner = st.clone();
                    let ret = self.region_ret.clone();
                    self.region_stmts(branch, scope, ret.as_ref(), &mut inner);
                }
            }
            Expr::Region(_) => {
                // Checked by its own `Expr::Region` arm in check_expr_inner,
                // which walks the body once and promotes the tail value.
            }
        }
    }

    /// Check a call's arguments: a tainted value is either promoted (an
    /// Ident with a promotable type) or rejected.
    fn region_call_args(
        &mut self,
        name: &str,
        args: &[Expr],
        scope: &Scope,
        st: &RegionState,
        pos: (usize, usize),
    ) {
        if Self::region_consume_name(name) {
            return;
        }
        // Constructors hand their result to the enclosing store, which
        // promotes the whole value; promoting the payload here would copy it
        // twice.
        let ctor = name.contains("::") || matches!(name, "some" | "ok" | "err");
        for a in args {
            if !self.region_may_taint(a, scope, st) {
                continue;
            }
            let promotable = !ctor
                && match a {
                    Expr::Ident(n) => scope
                        .lookup(n)
                        .map(|v| self.region_arg_promotable_ty(&v.ty))
                        .unwrap_or(false),
                    _ => false,
                };
            if promotable {
                self.region_arg_promotions.insert(a.addr());
            } else {
                self.err(
                    "region",
                    format!("region value escapes through call to '{}'", name),
                    pos.0,
                    pos.1,
                );
            }
        }
    }

    /// R-5.3: argument types codegen can promote and hand to a callee.
    /// Named/Option/Result values are excluded: passing a promoted aggregate
    /// by value has no ownership rule yet.
    pub fn region_arg_promotable_ty(&self, rt: &RType) -> bool {
        match rt {
            RType::Named(_) | RType::Option(_) | RType::Result(_, _) => false,
            _ => self.region_promotable_ty(rt),
        }
    }

    /// May this expression carry a pointer into the active region?
    fn region_may_taint(&self, e: &Expr, scope: &Scope, st: &RegionState) -> bool {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Out(_)
            | Expr::None => false,
            // Literals are static globals, not region allocations.
            Expr::Str(_) => false,
            // Enum/state paths construct a boxed value.
            Expr::Ident(n) => st.is_tainted(n) || n.contains("::"),
            Expr::Interp(_) => true,
            Expr::Old(x) | Expr::Unary(_, x) | Expr::Try(x) | Expr::TraitRef(x, _) => {
                self.region_may_taint(x, scope, st)
            }
            Expr::Ok(p) | Expr::Err(p) | Expr::Some(p) => p
                .as_ref()
                .map(|x| self.region_may_taint(x, scope, st))
                .unwrap_or(false),
            Expr::Binary(op, a, b) => {
                let ta = self.region_may_taint(a, scope, st);
                let tb = self.region_may_taint(b, scope, st);
                if matches!(op, BinaryOp::Add) {
                    return ta || tb || self.region_heapish(a, scope) || self.region_heapish(b, scope);
                }
                ta || tb
            }
            Expr::Range(a, b) => {
                self.region_may_taint(a, scope, st) || self.region_may_taint(b, scope, st)
            }
            Expr::Call(c, _) => {
                let name = match c.as_ref() {
                    Expr::Ident(n) => n.rsplit("::").next().unwrap_or(n),
                    _ => "",
                };
                !Self::region_scalar_name(name)
            }
            Expr::MethodCall(_, name, _) => !Self::region_scalar_name(name),
            Expr::Field(base, _) | Expr::Index(base, _) => self.region_may_taint(base, scope, st),
            Expr::StructInit(_, _) | Expr::Lambda(_) | Expr::Spawn(_) => true,
            Expr::Match(me) => {
                self.region_may_taint(&me.value, scope, st)
                    || me.arms.iter().any(|a| {
                        a.guard
                            .as_ref()
                            .map(|g| self.region_may_taint(g, scope, st))
                            .unwrap_or(false)
                            || self.region_may_taint(&a.body, scope, st)
                    })
            }
            Expr::List(items) => items.iter().any(|x| self.region_may_taint(x, scope, st)),
            Expr::Map(kvs) => kvs.iter().any(|(k, v)| {
                self.region_may_taint(k, scope, st) || self.region_may_taint(v, scope, st)
            }),
            Expr::Block(b) => self.block_may_taint(&b.stmts, scope, st),
            Expr::If(i) => {
                self.region_may_taint(&i.condition, scope, st)
                    || self.block_may_taint(&i.then_body, scope, st)
                    || self.block_may_taint(&i.else_body, scope, st)
            }
            // A nested region promotes its own value out at its boundary, but
            // that copy is still an allocation of the enclosing arena.
            Expr::Region(_) => true,
        }
    }

    /// Taint of a block's value: walk its binders into a local state copy,
    /// then ask whether the tail expression is tainted.
    fn block_may_taint(&self, stmts: &[Stmt], scope: &Scope, st: &RegionState) -> bool {
        let mut local = st.clone();
        for s in stmts {
            match s {
                Stmt::Let(l) => {
                    let t = self.region_may_taint(&l.value, scope, &local);
                    local.declare(&l.name, t);
                }
                Stmt::Assign(a) => {
                    let t = self.region_may_taint(&a.value, scope, &local);
                    if let Expr::Ident(n) = &a.target {
                        if local.is_local(n) {
                            local.set_tainted(n, t);
                        }
                    }
                }
                _ => {}
            }
        }
        block_tail(stmts)
            .map(|e| self.region_may_taint(e, scope, &local))
            .unwrap_or(false)
    }

    /// Syntactically heap-typed: a tainted value here would really be a pointer.
    fn region_heapish(&self, e: &Expr, scope: &Scope) -> bool {
        match e {
            Expr::Ident(n) => scope
                .lookup(n)
                .map(|v| Self::region_heap_ty(&v.ty))
                .unwrap_or(false),
            Expr::Str(_)
            | Expr::Interp(_)
            | Expr::StructInit(_, _)
            | Expr::List(_)
            | Expr::Map(_)
            | Expr::Lambda(_)
            | Expr::Spawn(_) => true,
            Expr::Call(c, _) => {
                let name = match c.as_ref() {
                    Expr::Ident(n) => n.rsplit("::").next().unwrap_or(n),
                    _ => "",
                };
                !Self::region_scalar_name(name)
            }
            Expr::MethodCall(_, name, _) => !Self::region_scalar_name(name),
            Expr::Binary(_, a, b) | Expr::Range(a, b) | Expr::Index(a, b) => {
                self.region_heapish(a, scope) || self.region_heapish(b, scope)
            }
            Expr::Field(b, _) | Expr::Try(b) | Expr::Old(b) | Expr::Unary(_, b) => {
                self.region_heapish(b, scope)
            }
            Expr::Ok(p) | Expr::Err(p) | Expr::Some(p) => {
                p.as_ref().map(|x| self.region_heapish(x, scope)).unwrap_or(false)
            }
            // Conservative: the match may yield the scrutinee or any arm's
            // value; a guard only reads.
            Expr::Match(me) => {
                self.region_heapish(&me.value, scope)
                    || me.arms.iter().any(|a| {
                        a.guard.as_ref().map(|g| self.region_heapish(g, scope)).unwrap_or(false)
                            || self.region_heapish(&a.body, scope)
                    })
            }
            Expr::Block(b) => block_tail(&b.stmts)
                .map(|t| self.region_heapish(t, scope))
                .unwrap_or(false),
            Expr::If(i) => {
                block_tail(&i.then_body)
                    .map(|t| self.region_heapish(t, scope))
                    .unwrap_or(false)
                    || block_tail(&i.else_body)
                        .map(|t| self.region_heapish(t, scope))
                        .unwrap_or(false)
            }
            Expr::Region(r) => block_tail(&r.body)
                .map(|t| self.region_heapish(t, scope))
                .unwrap_or(false),
            _ => false,
        }
    }

    /// R-5.3: types whose values codegen can deep-copy out of a region at a
    /// direct store. Kept in lockstep with `promote_value`'s copy glue:
    /// anything not listed here stays a compile error instead of reaching an
    /// unimplemented copy.
    pub fn region_promotable_ty(&self, rt: &RType) -> bool {
        let mut visited = HashSet::new();
        self.region_promotable_in(rt, &mut visited)
    }

    fn region_promotable_in(&self, rt: &RType, visited: &mut HashSet<String>) -> bool {
        match rt {
            RType::Str => true,
            RType::List(e) => self.region_slot_copyable(e, visited),
            RType::Map(k, v) => {
                self.region_slot_copyable(k, visited) && self.region_slot_copyable(v, visited)
            }
            // The payload travels in a slot, so it must be slot-copyable:
            // nested Option/Result wrappers are stack pointers.
            RType::Option(t) => self.region_slot_copyable(t, visited),
            RType::Result(t, e) => {
                self.region_slot_copyable(t, visited) && self.region_slot_copyable(e, visited)
            }
            RType::Named(n) => {
                if !visited.insert(n.clone()) {
                    return false;
                }
                let ok = if let Some(si) = self.structs.get(n) {
                    si.fields
                        .iter()
                        .all(|f| self.region_promotable_in(&f.ty, visited))
                } else if let Some(ei) = self.enums.get(n) {
                    ei.variants
                        .iter()
                        .all(|va| va.fields.iter().all(|t| self.region_promotable_in(t, visited)))
                } else {
                    false
                };
                visited.remove(n);
                ok
            }
            RType::Int | RType::Float | RType::Bool | RType::I8 | RType::I16 | RType::I32
            | RType::U8 | RType::U16 | RType::U32 | RType::U64 | RType::F32 | RType::Empty
            | RType::Error | RType::Handle(_) | RType::Actor(_) => true,
            _ => false,
        }
    }

    /// R-5.3: types a container slot may hold so the runtime can copy it by
    /// kind. Option/Result slots are stack wrappers (not copyable) and `Any`
    /// has no static type to copy through.
    fn region_slot_copyable(&self, rt: &RType, visited: &mut HashSet<String>) -> bool {
        match rt {
            RType::Str => true,
            RType::List(e) => self.region_slot_copyable(e, visited),
            RType::Map(k, v) => {
                self.region_slot_copyable(k, visited) && self.region_slot_copyable(v, visited)
            }
            RType::Named(n) => self.region_promotable_in(&RType::Named(n.clone()), visited),
            RType::Int | RType::Float | RType::Bool | RType::I8 | RType::I16 | RType::I32
            | RType::U8 | RType::U16 | RType::U32 | RType::U64 | RType::F32 | RType::Empty
            | RType::Error | RType::Handle(_) | RType::Actor(_) => true,
            _ => false,
        }
    }

    fn region_heap_ty(rt: &RType) -> bool {
        !matches!(
            rt,
            RType::Int
                | RType::Float
                | RType::Bool
                | RType::I8
                | RType::I16
                | RType::I32
                | RType::U8
                | RType::U16
                | RType::U32
                | RType::U64
                | RType::F32
                | RType::Empty
                | RType::Error
                | RType::Handle(_)
                | RType::Actor(_)
        )
    }

    /// Methods whose result is a scalar: no region pointer can flow out.
    fn region_scalar_name(n: &str) -> bool {
        matches!(
            n,
            "length"
                | "len"
                | "byte_at"
                | "ord"
                | "hash"
                | "contains"
                | "index_of"
                | "is_empty"
                | "char_count"
                | "byte_index_of_char"
                | "compare"
                | "to_int"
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
                | "floor"
                | "ceil"
                | "round"
                | "trunc"
                | "sqrt"
                | "pow"
                | "sin"
                | "cos"
                | "tan"
                | "log"
                | "log10"
                | "exp"
                | "abs"
                | "min"
                | "max"
        )
    }

    /// Methods that may receive a region value: they read it or copy it out.
    fn region_consume_name(n: &str) -> bool {
        Self::region_scalar_name(n) || matches!(n, "str" | "print" | "println" | "assert")
    }

    fn region_pattern_binds(p: &Expr, out: &mut Vec<String>) {
        match p {
            Expr::Ident(n) => {
                if n != "_" && !n.contains("::") {
                    out.push(n.clone());
                }
            }
            Expr::Call(_, args) => {
                for a in args {
                    Self::region_pattern_binds(a, out);
                }
            }
            Expr::Ok(x) | Expr::Err(x) | Expr::Some(x) => {
                if let Some(x) = x {
                    Self::region_pattern_binds(x, out);
                }
            }
            Expr::Binary(_, a, b) => {
                Self::region_pattern_binds(a, out);
                Self::region_pattern_binds(b, out);
            }
            Expr::StructInit(_, fields) => {
                for (_, f) in fields {
                    Self::region_pattern_binds(f, out);
                }
            }
            Expr::List(items) => {
                for it in items {
                    Self::region_pattern_binds(it, out);
                }
            }
            _ => {}
        }
    }

    /// Check one arm pattern of a `match` (statement or expression form)
    /// against the scrutinee type, binding names into `inner`.
    fn check_match_pattern(
        &mut self,
        vt: &Option<RType>,
        pat: &Expr,
        inner: &mut Scope,
        ret_ty: Option<&RType>,
        target: &RType,
        gated: &Option<String>,
    ) {
        match pat {
            // L7: enum patterns. `Shape::Empty` (unit) and
            // `Shape::Circle(r, ...)` (payload) dispatch on the
            // enum's discriminant; payload names bind.
            Expr::Call(call_callee, binds) => {
                if let Expr::Ident(cname) = call_callee.as_ref() {
                    if let Some((enum_name, variant)) = cname.split_once("::") {
                        if let Some(info) = self.enums.get(enum_name).cloned() {
                            self.check_enum_pat_match(
                                vt, enum_name, &info, variant, binds, inner, ret_ty, target,
                                gated,
                            );
                            return;
                        }
                    }
                }
                self.check_expr(pat, inner, ret_ty, target, gated);
            }
            Expr::Ident(name) if name.contains("::") => {
                if let Some((enum_name, variant)) = name.split_once("::") {
                    if let Some(info) = self.enums.get(enum_name).cloned() {
                        self.check_enum_pat_match(
                            vt, enum_name, &info, variant, &[], inner, ret_ty, target, gated,
                        );
                        return;
                    }
                }
                // A state path (value pattern, no binding).
                let _ = self.check_expr(pat, inner, ret_ty, target, gated);
            }
            Expr::Ident(name) => {
                if name != "_" {
                    inner.push(name.clone(), RType::Any, false);
                }
            }
            tag @ (Expr::Ok(b) | Expr::Err(b)) => {
                match b.as_deref() {
                    Some(Expr::Ident(name)) if name != "_" => {
                        let is_ok = matches!(tag, Expr::Ok(_));
                        let pt = match vt {
                            Some(RType::Result(t, _)) if is_ok => (**t).clone(),
                            Some(RType::Result(_, e)) => (**e).clone(),
                            Some(RType::Option(t)) if is_ok => (**t).clone(),
                            _ => RType::Any,
                        };
                        inner.push(name.clone(), pt, false);
                    }
                    Some(Expr::Ident(_)) => {}
                    Some(other) => {
                        self.check_expr(other, inner, ret_ty, target, gated);
                    }
                    None => {}
                }
            }
            Expr::Some(b) => {
                if let Some(vt) = vt {
                    if !matches!(vt, RType::Option(_) | RType::Any) {
                        self.err_at(
                            "type",
                            "pattern `some(v)` requires an Option scrutinee",
                        );
                    }
                }
                match b.as_deref() {
                    Some(Expr::Ident(name)) if name != "_" => {
                        let pt = match vt {
                            Some(RType::Option(t)) => (**t).clone(),
                            _ => RType::Any,
                        };
                        inner.push(name.clone(), pt, false);
                    }
                    Some(Expr::Ident(_)) => {}
                    Some(other) => {
                        self.check_expr(other, inner, ret_ty, target, gated);
                    }
                    None => {}
                }
            }
            Expr::None => {
                if let Some(vt) = vt {
                    if !matches!(vt, RType::Option(_) | RType::Any) {
                        self.err_at(
                            "type",
                            "pattern `none` requires an Option scrutinee",
                        );
                    }
                }
            }
            // L7: `lo..hi` range pattern - the scrutinee must be
            // Int and both bounds Int.
            Expr::Range(lo, hi) => {
                if let Some(vt) = vt {
                    if !matches!(vt, RType::Int | RType::Any) {
                        self.err_at(
                            "type",
                            format!("range pattern requires an Int scrutinee, got {:?}", vt),
                        );
                    }
                }
                for b in [lo.as_ref(), hi.as_ref()] {
                    match self.check_expr(b, inner, ret_ty, target, gated) {
                        None | Some(RType::Any) | Some(RType::Int) => {}
                        Some(other) => self.err_at(
                            "type",
                            format!("range pattern bounds must be Int, got {:?}", other),
                        ),
                    }
                }
            }
            _ => {
                self.check_expr(pat, inner, ret_ty, target, gated);
            }
        }
    }

    /// Check a `match` arm guard in the arm's scope (pattern bindings are
    /// visible); it must be Bool.
    fn check_match_guard(
        &mut self,
        guard: Option<&Expr>,
        inner: &mut Scope,
        ret_ty: Option<&RType>,
        target: &RType,
        gated: &Option<String>,
    ) {
        let Some(g) = guard else { return };
        match self.check_expr(g, inner, ret_ty, target, gated) {
            None | Some(RType::Bool) | Some(RType::Any) => {}
            Some(other) => self.err_at(
                "type",
                format!("match guard must be Bool, got {:?}", other),
            ),
        }
    }

    /// L7: exhaustive-match diagnostic - every enum variant must be covered,
    /// or a catch-all (`_` / binding) arm must exist. Shared by the statement
    /// and expression forms; `patterns` is every pattern of every arm.
    fn check_match_exhaustive(&mut self, vt: &Option<RType>, patterns: &[&Expr]) {
        let Some(RType::Named(en)) = vt else { return };
        let Some(info) = self.enums.get(en).cloned() else { return };
        let covered: Vec<&str> = patterns
            .iter()
            .filter_map(|pat| {
                match pat {
                    Expr::Call(c, _) => match c.as_ref() {
                        Expr::Ident(n) => n.split_once("::").map(|(_, v)| v),
                        _ => None,
                    },
                    Expr::Ident(n) if n.contains("::") => n.split_once("::").map(|(_, v)| v),
                    Expr::Ident(_) => Some("_"), // catch-all binding
                    Expr::Int(_) | Expr::Str(_) | Expr::Bool(_) => Some("_"),
                    Expr::Range(_, _) => Some("_"),
                    _ => None,
                }
            })
            .collect();
        let has_catchall = covered.contains(&"_");
        let missing: Vec<String> = info
            .variants
            .iter()
            .map(|v| v.name.clone())
            .filter(|v| !covered.contains(&v.as_str()))
            .collect();
        if !has_catchall && !missing.is_empty() {
            self.err_at(
                "type",
                format!(
                    "non-exhaustive match on '{}': missing {}",
                    en,
                    missing.join(", ")
                ),
            );
        }
        // L7 nested: when an outer variant is covered only by
        // patterns that break its enum-typed payloads out into
        // nested variants, those inner variants must also be
        // covered (a plain-name / `_` payload bind anywhere
        // counts as an inner catch-all).
        if !has_catchall {
            let mut inner_plain: HashSet<(String, usize)> = HashSet::new();
            let mut inner_cov: HashMap<(String, usize), (String, Vec<String>)> = HashMap::new();
            for pat in patterns {
                let (variant, binds) = match pat {
                    Expr::Call(c, binds) => match c.as_ref() {
                        Expr::Ident(n) => {
                            match n.split_once("::") {
                                Some((e, v)) if e == en => (v, binds.as_slice()),
                                _ => continue,
                            }
                        }
                        _ => continue,
                    },
                    Expr::Ident(n) => match n.split_once("::") {
                        Some((e, v)) if e == en => (v, &[][..]),
                        _ => continue,
                    },
                    _ => continue,
                };
                let Some(vv) = info.variants.iter().find(|v| v.name == variant) else {
                    continue;
                };
                for (i, b) in binds.iter().enumerate() {
                    let Some(ft) = vv.fields.get(i) else { continue };
                    if !matches!(ft, RType::Named(_)) {
                        continue;
                    }
                    let RType::Named(inn) = ft else { unreachable!() };
                    if !self.enums.contains_key(inn) {
                        continue;
                    }
                    let key = (variant.to_string(), i);
                    if let Some((ien, iv, _)) = Self::nested_enum_pat(b) {
                        if ien == *inn {
                            let icov = inner_cov.entry(key.clone()).or_insert_with(|| {
                                (inn.clone(), Vec::new())
                            });
                            if !icov.1.contains(&iv) {
                                icov.1.push(iv);
                            }
                        } else {
                            inner_plain.insert(key);
                        }
                    } else {
                        inner_plain.insert(key);
                    }
                }
            }
            for ((variant, i), (inn, covering)) in &inner_cov {
                if inner_plain.contains(&(variant.clone(), *i)) {
                    continue;
                }
                let all_inner: Vec<String> = match self.enums.get(inn) {
                    Some(e) => e.variants.iter().map(|v| v.name.clone()).collect(),
                    None => continue,
                };
                let imissing: Vec<String> = all_inner
                    .into_iter()
                    .filter(|v| !covering.contains(v))
                    .collect();
                if !imissing.is_empty() {
                    self.err_at(
                        "type",
                        format!(
                            "non-exhaustive match on '{}': missing {} inside {}::{}",
                            en,
                            imissing.join(", "),
                            variant,
                            inn
                        ),
                    );
                }
            }
        }
    }

    /// L7: type-check an enum match arm pattern `Shape::Variant(binds)` (or a
    /// unit `Shape::Variant` with empty binds). Validates the variant exists,
    /// the scrutinee is that enum, and binds each payload name to its field
    /// type.
    #[allow(clippy::too_many_arguments)]
    fn check_enum_pat_match(
        &mut self,
        vt: &Option<RType>,
        enum_name: &str,
        info: &EnumInfo,
        variant: &str,
        binds: &[Expr],
        inner: &mut Scope,
        ret_ty: Option<&RType>,
        target: &RType,
        gated: &Option<String>,
    ) {
        let Some(v) = info.variants.iter().find(|v| v.name == variant) else {
            self.err_at(
                "type",
                format!("enum has no variant '{}'", variant),
            );
            return;
        };
        if let Some(RType::Named(en)) = vt {
            if en != enum_name {
                self.err_at(
                    "type",
                    format!("match scrutinee is enum '{}', pattern uses '{}'", en, enum_name),
                );
            }
        }
        if binds.len() != v.fields.len() {
            self.err_at(
                "type",
                format!(
                    "pattern '{}' expects {} payload binding{}, got {}",
                    variant,
                    v.fields.len(),
                    if v.fields.len() == 1 { "" } else { "s" },
                    binds.len()
                ),
            );
        }
        for (i, b) in binds.iter().enumerate() {
            let ft = if i < v.fields.len() { v.fields[i].clone() } else { RType::Any };
            // L7 nested: a payload whose declared type is an enum may itself
            // pattern-match its variants — `Outer::A(Inner::B(x))` (payload)
            // or `Outer::A(Inner::C)` (unit). Recurse so the inner names bind.
            if let Some((ien, iv, ib)) = Self::nested_enum_pat(b) {
                if matches!(&ft, RType::Named(n) if n == &ien) {
                    if let Some(iinfo) = self.enums.get(&ien).cloned() {
                        self.check_enum_pat_match(
                            &Some(RType::Named(ien.clone())),
                            &ien,
                            &iinfo,
                            &iv,
                            ib,
                            inner,
                            ret_ty,
                            target,
                            gated,
                        );
                        continue;
                    }
                }
            }
            match b {
                Expr::Ident(name) if name != "_" => {
                    inner.push(name.clone(), ft, false);
                }
                // `_` inside a variant payload is a wildcard: nothing binds.
                Expr::Ident(name) if name == "_" => {}
                other => {
                    let _ = self.check_expr(other, inner, ret_ty, target, gated);
                }
            }
        }
    }

    /// L7 nested: classify a bind as a nested enum-variant pattern
    /// (`Inner::B(x)` or unit `Inner::C`). `_` and plain names are not.
    fn nested_enum_pat<'a>(b: &'a Expr) -> Option<(String, String, &'a [Expr])> {
        match b {
            Expr::Call(callee, ibinds) => match callee.as_ref() {
                Expr::Ident(p) => {
                    p.split_once("::").map(|(e, v)| (e.to_string(), v.to_string(), ibinds.as_slice()))
                }
                _ => None,
            },
            Expr::Ident(p) => {
                p.split_once("::").map(|(e, v)| (e.to_string(), v.to_string(), &[][..]))
            }
            _ => None,
        }
    }

    fn check_lvalue(&mut self, expr: &Expr, scope: &Scope) -> Option<RType> {
        match expr {
            Expr::Ident(name) => match scope.lookup(name) {
                Some(v) => {
                    if !v.mutable {
                        self.err_at(
                            "mutability",
                            format!("cannot assign to immutable '{}'", name),
                        );
                    }
                    Some(v.ty.clone())
                }
                None => {
                    if self.consts.contains_key(name) {
                        self.err_at("mutability", format!("cannot assign to const '{}'", name));
                        return None;
                    }
                    if let Some(g) = self.globals.get(name) {
                        if !g.mutable {
                            self.err_at("mutability", format!("cannot assign to immutable global '{}'", name));
                            return None;
                        }
                        return Some(g.ty.clone());
                    }
                    self.err_at("name", format!("undefined variable '{}'", name));
                    None
                }
            },
            Expr::Field(base, fname) => {
                let base_ty = self.check_expr_inner(base, scope)?;
                if is_handle_rt(&base_ty) {
                    self.err_at(
                        "opaque",
                        format!(
                            "{:?} is opaque: cannot assign to field '{}' through it",
                            base_ty, fname
                        ),
                    );
                    return None;
                }
                self.check_field_receiver_mut(base, scope);
                match resolve_field(self, &base_ty, fname) {
                    Some(f) => {
                        self.gate_field_visibility(&base_ty, fname, &f);
                        if !f.mutable {
                            self.err_at(
                                "mutability",
                                format!("cannot assign to immutable field '{}'", fname),
                            );
                        }
                        Some(f.ty)
                    }
                    None => {
                        self.err_at("name", format!("no field '{}' on type {:?}", fname, base_ty));
                        None
                    }
                }
            }
            Expr::Index(base, idx) => {
                let base_ty = match self.check_expr_inner(base, scope) {
                    Some(t) => t,
                    None => return None,
                };
                let idx_ty = self.check_expr_inner(idx, scope);
                match base_ty {
                    RType::List(elem) => {
                        if let Some(RType::Int) = idx_ty {
                        } else if idx_ty.is_some() {
                            self.err_at("type", "list index must be an Int");
                        }
                        Some(*elem)
                    }
                    RType::Map(_, v) => {
                        if let Some(it) = idx_ty {
                            // best-effort: accept any key type the map declares
                            let _ = it;
                        }
                        Some(*v)
                    }
                    _ => {
                        self.err_at("type", "index assignment target must be a List or Map");
                        None
                    }
                }
            },
            _ => {
                self.err_at("mutability", "invalid assignment target");
                None
            }
        }
    }

    fn check_field_receiver_mut(&mut self, base: &Expr, scope: &Scope) {
        let name = match base {
            Expr::Ident(n) => n.as_str(),
            _ => return,
        };
        if let Some(v) = scope.lookup(name) {
            if !v.mutable {
                self.err_at(
                    "mutability",
                    format!("cannot mutate fields of immutable '{}'", name),
                );
            }
        }
    }

    fn check_emit(&mut self, event: &Expr, scope: &Scope) {
        let (name, args) = match event {
            Expr::Call(callee, args) => {
                let Expr::Ident(n) = &**callee else {
                    self.err("event", "emit requires a named event call", 0, 0);
                    return;
                };
                (n.clone(), args)
            }
            Expr::Ident(n) => (n.clone(), &Vec::new()),
            _ => {
                self.err("event", "emit requires a named event call", 0, 0);
                return;
            }
        };
        let arg_tys: Vec<RType> = args
            .iter()
            .filter_map(|a| self.check_expr_inner(a, scope))
            .collect();
        // L5b: actor-message events are delivered via `send`, never plain emit.
        if let Some(actor) = self.message_events.get(&name).cloned() {
            self.err_at(
                "event",
                format!(
                    "'{}' is a message of actor '{}'; use send(handle, {}(...))",
                    name, actor, name
                ),
            );
        }
        if let Some(expected) = self.on_handlers.get(&name) {
            let expected = expected.clone();
            self.check_event_payload(&name, &arg_tys, &expected);
        }
    }

    fn check_send(&mut self, args: &[Expr], scope: &Scope) {
        if args.len() != 2 {
            self.err_at(
                "type",
                format!(
                    "send takes exactly two arguments: send(handle, Event(...)), got {}",
                    args.len()
                ),
            );
            return;
        }
        let handle_ty = self.check_expr_inner(&args[0], scope);
        let Some(RType::Actor(actor)) = handle_ty else {
            if let Some(ty) = handle_ty {
                self.err_at(
                    "type",
                    format!("send's first argument must be an actor handle, got {:?}", ty),
                );
            }
            return;
        };
        let (name, ev_args) = match &args[1] {
            Expr::Call(callee, a) => {
                let Expr::Ident(n) = &**callee else {
                    self.err_at("event", "send requires a named event call");
                    return;
                };
                (n.clone(), a)
            }
            Expr::Ident(n) => (n.clone(), &Vec::new()),
            _ => {
                self.err_at("event", "send requires a named event call");
                return;
            }
        };
        match self.message_events.get(&name) {
            Some(target_actor) if *target_actor == actor => {}
            Some(target_actor) => {
                self.err_at(
                    "event",
                    format!(
                        "'{}' is a message of actor '{}', but the handle is for '{}'",
                        name, target_actor, actor
                    ),
                );
                return;
            }
            None => {
                self.err_at(
                    "event",
                    format!(
                        "'{}' is not an actor message; declare its on-handler inside an actor impl",
                        name
                    ),
                );
                return;
            }
        }
        let arg_tys: Vec<RType> = ev_args
            .iter()
            .filter_map(|a| self.check_expr_inner(a, scope))
            .collect();
        if let Some(expected) = self.on_handlers.get(&name) {
            let expected = expected.clone();
            self.check_event_payload(&name, &arg_tys, &expected);
        }
    }

    fn check_event_payload(&mut self, name: &str, arg_tys: &[RType], expected: &[RType]) {
        if arg_tys.len() != expected.len() {
            self.err_at(
                "event",
                format!(
                    "emit {} payload arity mismatch: handler expects {}, got {}",
                    name,
                    expected.len(),
                    arg_tys.len()
                ),
            );
            return;
        }
        for (i, (got, want)) in arg_tys.iter().zip(expected.iter()).enumerate() {
            if got != want {
                self.err_at(
                    "event",
                    format!(
                        "emit {} payload arg {} type mismatch: handler expects {:?}, got {:?}",
                        name, i, want, got
                    ),
                );
            }
        }
    }

    fn check_expr(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        ret_ty: Option<&RType>,
        target: &RType,
        gated: &Option<String>,
    ) -> Option<RType> {
        let _ = (target, gated);
        let prev = std::mem::replace(&mut self.expr_ret_ty, ret_ty.cloned());
        let r = self.check_expr_inner(expr, scope);
        self.expr_ret_ty = prev;
        r
    }

    /// Type of a statement block in value position: its statements are
    /// checked in a child scope and its tail expression is the value.
    fn check_block_value(&mut self, stmts: &[Stmt], scope: &Scope) -> RType {
        let mut inner = Scope::new(Some(Box::new(scope.clone())));
        let ret = self.expr_ret_ty.clone();
        let target = RType::Any;
        let last = stmts.len().saturating_sub(1);
        let mut tail = None;
        for (i, s) in stmts.iter().enumerate() {
            if i == last {
                if let Stmt::Expr(e, ..) = s {
                    tail = Some(self.check_expr_inner(e, &inner).unwrap_or(RType::Any));
                    continue;
                }
            }
            self.check_stmt(s, &mut inner, ret.as_ref(), &target, &None);
        }
        tail.unwrap_or(RType::Empty)
    }

    /// Value branches must agree on one type, like match arms.
    fn unify_value_types(&mut self, a: RType, b: RType, what: &str) -> RType {
        if types_compatible(&a, &b) {
            a
        } else if types_compatible(&b, &a) {
            b
        } else {
            self.err_at(
                "type",
                format!("{} branches have incompatible types: {:?} and {:?}", what, a, b),
            );
            RType::Any
        }
    }

    // inner checker that only needs scope; used by check_expr and lvalue paths
    fn check_expr_inner(&mut self, expr: &Expr, scope: &Scope) -> Option<RType> {
        Some(match expr {
            Expr::Int(_) => RType::Int,
            Expr::Float(_) => RType::Float,
            Expr::Str(_) => RType::Str,
            Expr::Interp(parts) => {
                for part in parts {
                    let InterpPart::Expr(hole, spec) = part else { continue };
                    let t = self.check_expr_inner(hole, scope)?;
                    match &t {
                        RType::Int | RType::Float | RType::Bool | RType::Str => {}
                        _ => {
                            self.err_at(
                                "type",
                                format!(
                                    "interpolated values must be str()-able scalars or String, got {:?}",
                                    t
                                ),
                            );
                        }
                    }
                    if let Some(spec) = spec {
                        self.check_format_spec(spec, &t);
                    }
                }
                RType::Str
            }
            Expr::Bool(_) => RType::Bool,
            Expr::Ident(name) => self.resolve_ident(name, scope),
            Expr::Old(inner) => self.check_expr_inner(inner, scope)?,
            Expr::Ok(payload) => match payload {
                Some(p) => self.check_expr_inner(p, scope)?,
                None => RType::Empty,
            },
            Expr::Err(payload) => match payload {
                Some(p) => self.check_expr_inner(p, scope)?,
                None => RType::Error,
            },
            Expr::Some(payload) => {
                let inner = match payload {
                    Some(p) => Box::new(self.check_expr_inner(p, scope)?),
                    None => Box::new(RType::Empty),
                };
                RType::Option(inner)
            }
            Expr::None => RType::Option(Box::new(RType::Any)),
            // I2: untyped until it reaches a handle-typed context.
            Expr::Null => RType::Handle(NULL_TAG.to_string()),
            Expr::Out(_) => {
                self.err_at(
                    "type",
                    "out marks an extern out argument; it is only valid directly inside an extern call",
                );
                RType::Any
            }
            Expr::Unary(op, e) => {
                let t = self.check_expr_inner(e, scope)?;
                match (op, &t) {
                    (UnaryOp::Neg, RType::Int) => RType::Int,
                    (UnaryOp::Neg, RType::Float) => RType::Float,
                    (UnaryOp::Not, RType::Bool) => RType::Bool,
                    (UnaryOp::Bnot, RType::Int)
                    | (UnaryOp::Bnot, RType::I8)
                    | (UnaryOp::Bnot, RType::I16)
                    | (UnaryOp::Bnot, RType::I32)
                    | (UnaryOp::Bnot, RType::U8)
                    | (UnaryOp::Bnot, RType::U16)
                    | (UnaryOp::Bnot, RType::U32)
                    | (UnaryOp::Bnot, RType::U64) => t,
                    (UnaryOp::Neg, RType::Any)
                    | (UnaryOp::Not, RType::Any)
                    | (UnaryOp::Bnot, RType::Any) => t,
                    _ => {
                        self.err_at("type", format!("unary {:?} on {:?} not allowed", op, t));
                        RType::Any
                    }
                }
            }
            Expr::Binary(op, l, r) => {
                // I1: a bare integer/float literal operand adopts the other
                // side's width (`c + 1` where c is u32 is u32 + u32), matching
                // the declared-context coercion in types_compatible.
                let lt = self.check_expr_inner(l, scope)?;
                let rt = self.check_expr_inner(r, scope)?;
                let (lt, rt) = if is_numeric_rt(&lt)
                    && is_numeric_rt(&rt)
                    && lt != rt
                {
                    let int_width = matches!(
                        &rt,
                        RType::U8 | RType::U16 | RType::U32 | RType::U64 | RType::I8 | RType::I16 | RType::I32
                    ) || matches!(
                        &lt,
                        RType::U8 | RType::U16 | RType::U32 | RType::U64 | RType::I8 | RType::I16 | RType::I32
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
                        (rt.clone(), rt.clone())
                    } else if r_int && int_width {
                        (lt.clone(), lt.clone())
                    } else if l_float && rt == RType::F32 {
                        (rt.clone(), rt.clone())
                    } else if r_float && lt == RType::F32 {
                        (lt.clone(), lt.clone())
                    } else {
                        (lt, rt)
                    }
                } else {
                    (lt, rt)
                };
                self.check_binary(op, &lt, &rt)
            }
            Expr::Match(me) => {
                let vt = self.check_expr_inner(&me.value, scope);
                let target_any = RType::Any;
                let mut patterns: Vec<&Expr> = Vec::new();
                let mut arm_ty: Option<RType> = None;
                for arm in &me.arms {
                    let mut inner = Scope::new(Some(Box::new(scope.clone())));
                    for pat in arm.all_patterns() {
                        patterns.push(pat);
                        self.check_match_pattern(&vt, pat, &mut inner, None, &target_any, &None);
                    }
                    self.check_match_guard(arm.guard.as_ref(), &mut inner, None, &target_any, &None);
                    let t = self.check_expr_inner(&arm.body, &inner).unwrap_or(RType::Any);
                    // All arms must agree on one type: a value-producing
                    // match has a single result type.
                    arm_ty = Some(match arm_ty {
                        None => t,
                        Some(prev) => {
                            if types_compatible(&prev, &t) {
                                prev
                            } else if types_compatible(&t, &prev) {
                                t
                            } else {
                                self.err_at(
                                    "type",
                                    format!(
                                        "match arms have incompatible types: {:?} and {:?}",
                                        prev, t
                                    ),
                                );
                                RType::Any
                            }
                        }
                    });
                }
                self.check_match_exhaustive(&vt, &patterns);
                arm_ty.unwrap_or(RType::Any)
            }
            Expr::Block(b) => self.check_block_value(&b.stmts, scope),
            Expr::If(i) => {
                let cond = self.check_expr_inner(&i.condition, scope).unwrap_or(RType::Any);
                if cond != RType::Bool && cond != RType::Any {
                    self.err_at(
                        "type",
                        format!("if condition must be a Bool, got {:?}", cond),
                    );
                }
                let then_ty = self.check_block_value(&i.then_body, scope);
                let else_ty = self.check_block_value(&i.else_body, scope);
                self.unify_value_types(then_ty, else_ty, "if")
            }
            Expr::Region(r) => {
                let inner = Scope::new(Some(Box::new(scope.clone())));
                let ty = self.check_block_value(&r.body, &inner);
                let ret = self.expr_ret_ty.clone();
                let prev = std::mem::replace(&mut self.region_ret, ret.clone());
                let mut st = RegionState::default();
                self.region_stmts(&r.body, &inner, ret.as_ref(), &mut st);
                self.region_ret = prev;
                // The tail value escapes the region by design: it is this
                // expression's value. Promote it at the boundary. `heapish`
                // covers heap values the taint walk cannot see through
                // (e.g. a list literal's own allocation).
                if let Some(tail) = block_tail(&r.body) {
                    let escapes = self.region_may_taint(tail, &inner, &st)
                        || self.region_heapish(tail, &inner);
                    if escapes {
                        if self.region_promotable_ty(&ty) {
                            self.region_promotions.insert(tail.addr());
                        } else {
                            self.err(
                                "region",
                                format!(
                                    "region expression value of type {:?} cannot be promoted out of the region",
                                    ty
                                ),
                                r.line,
                                r.col,
                            );
                        }
                    }
                }
                ty
            }
            Expr::Lambda(lam) => self
                .check_lambda(lam, scope, None)
                .unwrap_or(RType::Any),
            Expr::Call(callee, args) => {
                // L7: `Shape::Circle(2.5)` — enum variant construction. The
                // callee is the `Enum::Variant` path; validate arity + payload
                // types and return the enum type.
                if let Expr::Ident(name) = callee.as_ref() {
                    if let Some((enum_name, variant)) = name.split_once("::") {
                        if let Some(info) = self.enums.get(enum_name).cloned() {
                            if let Some(v) = info.variants.iter().find(|v| v.name == variant) {
                                if args.len() != v.fields.len() {
                                    self.err_at(
                                        "type",
                                        format!(
                                            "variant '{}::{}' expects {} payload argument{}, got {}",
                                            enum_name,
                                            variant,
                                            v.fields.len(),
                                            if v.fields.len() == 1 { "" } else { "s" },
                                            args.len()
                                        ),
                                    );
                                }
                                for (i, a) in args.iter().enumerate() {
                                    let at = self.check_expr_inner(a, scope).unwrap_or(RType::Any);
                                    if i < v.fields.len() {
                                        let ft = &v.fields[i];
                                        if !types_compatible(ft, &at) && *ft != RType::Any && at != RType::Any {
                                            self.err_at(
                                                "type",
                                                format!(
                                                    "variant '{}::{}' payload {}: expected {:?}, got {:?}",
                                                    enum_name, variant, i, ft, at
                                                ),
                                            );
                                        }
                                    }
                                }
                                return Some(RType::Named(enum_name.to_string()));
                            }
                            // A known enum with an unknown variant is a precise
                            // error, not an unknown-function fallthrough.
                            self.err_at(
                                "type",
                                format!(
                                    "enum '{}' has no variant '{}'",
                                    enum_name, variant
                                ),
                            );
                            return Some(RType::Any);
                        }
                    }
                }
                let mut ty = RType::Any;
                if let Expr::Lambda(lam) = callee.as_ref() {
                    // Direct call on a lambda literal: `|x| x * 2 (3)`.
                    if let Some(RType::Func(params, ret)) = self.check_lambda(lam, scope, None) {
                        self.check_args(args, &params, scope);
                        ty = (*ret).clone();
                    }
                    return Some(ty);
                }
                let mut builtin = false;
                if let Expr::Ident(name) = callee.as_ref() {
                    match name.as_str() {
                        "print" | "println" => {
                            builtin = true;
                            self.check_printable(args, name, scope);
                            ty = RType::Empty;
                        }
                        "str" => {
                            builtin = true;
                            self.check_printable(args, name, scope);
                            ty = RType::Str;
                        }
                        "ord" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("ord takes exactly one argument, got {}", args.len()));
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    None | Some(RType::Str) => {}
                                    Some(other) => self.err_at("type", format!("ord argument must be a String, got {:?}", other)),
                                }
                            }
                            ty = RType::Int;
                        }
                        "chr" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("chr takes exactly one argument, got {}", args.len()));
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    None | Some(RType::Int) => {}
                                    Some(other) => self.err_at("type", format!("chr argument must be an Int, got {:?}", other)),
                                }
                            }
                            ty = RType::Str;
                        }
                        "regex_match" => {
                            builtin = true;
                            if args.len() != 2 {
                                self.err_at("type", format!("regex_match takes exactly two arguments, got {}", args.len()));
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    None | Some(RType::Str) => {}
                                    Some(other) => self.err_at("type", format!("regex_match pattern must be a String, got {:?}", other)),
                                }
                                match self.check_expr_inner(&args[1], scope) {
                                    None | Some(RType::Str) => {}
                                    Some(other) => self.err_at("type", format!("regex_match text must be a String, got {:?}", other)),
                                }
                            }
                            ty = RType::Bool;
                        }
                        "thread_spawn" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at(
                                    "type",
                                    format!("thread_spawn takes one closure argument, got {}", args.len()),
                                );
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    Some(RType::Func(_, _)) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("thread_spawn requires a closure, got {:?}", other),
                                    ),
                                    None => {}
                                }
                            }
                            ty = RType::Int;
                        }
                        "io_watch" => {
                            builtin = true;
                            if args.len() != 3 {
                                self.err_at(
                                    "type",
                                    format!("io_watch takes 3 arguments (handle, events, closure), got {}", args.len()),
                                );
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    None | Some(RType::Handle(_)) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("io_watch handle must be a Handle, got {:?}", other),
                                    ),
                                }
                                match self.check_expr_inner(&args[1], scope) {
                                    None | Some(RType::Int) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("io_watch events must be an Int, got {:?}", other),
                                    ),
                                }
                                match self.check_expr_inner(&args[2], scope) {
                                    Some(RType::Func(_, _)) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("io_watch requires a closure, got {:?}", other),
                                    ),
                                    None => {}
                                }
                            }
                            ty = RType::Int;
                        }
                        "io_unwatch" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at(
                                    "type",
                                    format!("io_unwatch takes one handle argument, got {}", args.len()),
                                );
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    None | Some(RType::Handle(_)) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("io_unwatch handle must be a Handle, got {:?}", other),
                                    ),
                                }
                            }
                            ty = RType::Empty;
                        }
                        "argc" => {
                            builtin = true;
                            if !args.is_empty() {
                                self.err_at("type", "argc takes no arguments");
                            }
                            ty = RType::Int;
                        }
                        "sleep" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at(
                                    "type",
                                    format!("sleep takes exactly one argument, got {}", args.len()),
                                );
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    None | Some(RType::Int) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("sleep argument must be an Int, got {:?}", other),
                                    ),
                                }
                            }
                            ty = RType::Empty;
                        }
                        "arg" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at(
                                    "type",
                                    format!("arg takes exactly one argument, got {}", args.len()),
                                );
                            } else {
                                match self.check_expr_inner(&args[0], scope) {
                                    None | Some(RType::Any) | Some(RType::Int) => {}
                                    Some(other) => self.err_at(
                                        "type",
                                        format!("arg index must be an Int, got {:?}", other),
                                    ),
                                }
                            }
                            ty = RType::Str;
                        }
                        "read_file" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("read_file takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::Str) {
                                    self.err_at("type", format!("read_file path must be a String, got {:?}", other));
                                }
                            }
                            ty = RType::Result(Box::new(RType::Str), Box::new(RType::Str));
                        }
                        "write_file" => {
                            builtin = true;
                            if args.len() != 2 {
                                self.err_at("type", format!("write_file takes exactly two arguments, got {}", args.len()));
                            } else {
                                for a in args {
                                    if let Some(other) = self.check_expr_inner(a, scope) {
                                        if !matches!(other, RType::Any | RType::Str) {
                                            self.err_at("type", format!("write_file arguments must be Strings, got {:?}", other));
                                        }
                                    }
                                }
                            }
                            ty = RType::Result(Box::new(RType::Int), Box::new(RType::Str));
                        }
                        "file_exists" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("file_exists takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::Str) {
                                    self.err_at("type", format!("file_exists path must be a String, got {:?}", other));
                                }
                            }
                            ty = RType::Bool;
                        }
                        "read_line" => {
                            builtin = true;
                            if !args.is_empty() {
                                self.err_at("type", "read_line takes no arguments");
                            }
                            ty = RType::Result(Box::new(RType::Str), Box::new(RType::Str));
                        }
                        "list_dir" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("list_dir takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::Str) {
                                    self.err_at("type", format!("list_dir path must be a String, got {:?}", other));
                                }
                            }
                            ty = RType::Result(
                                Box::new(RType::List(Box::new(RType::Str))),
                                Box::new(RType::Str),
                            );
                        }
                        "str_from_chars" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("str_from_chars takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::List(_)) {
                                    self.err_at("type", format!("str_from_chars argument must be a List, got {:?}", other));
                                }
                            }
                            ty = RType::Str;
                        }
                        "now_ms" => {
                            builtin = true;
                            if !args.is_empty() {
                                self.err_at("type", "now_ms takes no arguments");
                            }
                            ty = RType::Int;
                        }
                        "rand_seed" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("rand_seed takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::Int) {
                                    self.err_at("type", format!("rand_seed argument must be an Int, got {:?}", other));
                                }
                            }
                            ty = RType::Empty;
                        }
                        "rand_int" => {
                            builtin = true;
                            if args.len() != 2 {
                                self.err_at("type", format!("rand_int takes exactly two arguments, got {}", args.len()));
                            } else {
                                for a in args {
                                    if let Some(other) = self.check_expr_inner(a, scope) {
                                        if !matches!(other, RType::Any | RType::Int) {
                                            self.err_at("type", format!("rand_int bounds must be Ints, got {:?}", other));
                                        }
                                    }
                                }
                            }
                            ty = RType::Int;
                        }
                        "rand_float" => {
                            builtin = true;
                            if !args.is_empty() {
                                self.err_at("type", "rand_float takes no arguments");
                            }
                            ty = RType::Float;
                        }
                        "hash" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("hash takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::Int | RType::Bool | RType::Str) {
                                    self.err_at(
                                        "type",
                                        format!("hash argument must be an Int, Bool, or String, got {:?}", other),
                                    );
                                }
                            }
                            ty = RType::Int;
                        }
                        "str_to_int" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("str_to_int takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::Str) {
                                    self.err_at("type", format!("str_to_int argument must be a String, got {:?}", other));
                                }
                            }
                            ty = RType::Result(Box::new(RType::Int), Box::new(RType::Str));
                        }
                        "secure_rand" => {
                            builtin = true;
                            if !args.is_empty() {
                                self.err_at("type", format!("secure_rand takes no arguments, got {}", args.len()));
                            }
                            ty = RType::Int;
                        }
                        "sha256" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at("type", format!("sha256 takes exactly one argument, got {}", args.len()));
                            } else if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                if !matches!(other, RType::Any | RType::Str) {
                                    self.err_at("type", format!("sha256 argument must be a String, got {:?}", other));
                                }
                            }
                            ty = RType::Str;
                        }
                        "hmac_sha256" => {
                            builtin = true;
                            if args.len() != 2 {
                                self.err_at("type", format!("hmac_sha256 takes exactly two arguments, got {}", args.len()));
                            } else {
                                if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                    if !matches!(other, RType::Any | RType::Str) {
                                        self.err_at("type", format!("hmac_sha256 key must be a String, got {:?}", other));
                                    }
                                }
                                if let Some(other) = self.check_expr_inner(&args[1], scope) {
                                    if !matches!(other, RType::Any | RType::Str) {
                                        self.err_at("type", format!("hmac_sha256 data must be a String, got {:?}", other));
                                    }
                                }
                            }
                            ty = RType::Str;
                        }
                        "aes_encrypt" => {
                            builtin = true;
                            if args.len() != 2 {
                                self.err_at("type", format!("aes_encrypt takes exactly two arguments, got {}", args.len()));
                            } else {
                                if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                    if !matches!(other, RType::Any | RType::Str) {
                                        self.err_at("type", format!("aes_encrypt key must be a String, got {:?}", other));
                                    }
                                }
                                if let Some(other) = self.check_expr_inner(&args[1], scope) {
                                    if !matches!(other, RType::Any | RType::Str) {
                                        self.err_at("type", format!("aes_encrypt plaintext must be a String, got {:?}", other));
                                    }
                                }
                            }
                            ty = RType::Str;
                        }
                        "aes_decrypt" => {
                            builtin = true;
                            if args.len() != 2 {
                                self.err_at("type", format!("aes_decrypt takes exactly two arguments, got {}", args.len()));
                            } else {
                                if let Some(other) = self.check_expr_inner(&args[0], scope) {
                                    if !matches!(other, RType::Any | RType::Str) {
                                        self.err_at("type", format!("aes_decrypt key must be a String, got {:?}", other));
                                    }
                                }
                                if let Some(other) = self.check_expr_inner(&args[1], scope) {
                                    if !matches!(other, RType::Any | RType::Str) {
                                        self.err_at("type", format!("aes_decrypt ciphertext must be a String, got {:?}", other));
                                    }
                                }
                            }
                            ty = RType::Str;
                        }
                        "actor_id" => {
                            builtin = true;
                            if args.len() != 1 {
                                self.err_at(
                                    "type",
                                    format!("actor_id takes exactly one argument, got {}", args.len()),
                                );
                            }
                            if let Some(a) = args.first() {
                                let at = self.check_expr_inner(a, scope);
                                if !matches!(at, Some(RType::Actor(_))) {
                                    self.err_at(
                                        "type",
                                        format!("actor_id argument must be an actor, got {:?}", at),
                                    );
                                }
                            }
                            ty = RType::Int;
                        }
                        "send" => {
                            builtin = true;
                            self.check_send(args, scope);
                            ty = RType::Bool;
                        }
                        _ => {}
                    }
                }
                if !builtin {
                    if let Expr::Ident(name) = callee.as_ref() {
                        // Check if it's an extern function
                        if let Some(extern_fn) = self.extern_fns.get(name) {
                            let fname = extern_fn.name.clone();
                            let params = extern_fn.params.clone();
                            let ret_ty = extern_fn.ret_ty.clone();
                            self.check_extern_call(&fname, &params, args, scope);
                            ty = ret_ty.unwrap_or(RType::Empty);
                        } else {
                            match scope.lookup(name) {
                                Some(v) => match &v.ty {
                                    RType::Func(params, ret) => {
                                        self.check_args(args, params, scope);
                                        ty = (**ret).clone();
                                    }
                                    _ => self
                                        .err_at("type", format!("'{}' is not callable", name)),
                                },
                                None => self.err_at("name", format!("unknown function '{}'", name)),
                            }
                        }
                    } else {
                        // L8: a non-Ident callee (e.g. a curried call result
                        // `add(5)(3)`) may still be a Func; resolve its type and
                        // check the arguments against its params.
                        let callee_ty = self.check_expr_inner(callee, scope);
                        if let Some(RType::Func(params, ret)) = &callee_ty {
                            self.check_args(args, params, scope);
                            ty = (**ret).clone();
                        } else {
                            for a in args {
                                if !matches!(a, Expr::Lambda(_)) {
                                    self.check_expr_inner(a, scope);
                                }
                            }
                        }
                    }
                }
                ty
            }
            Expr::Field(base, fname) => {
                let base_ty = self.check_expr_inner(base, scope)?;
                if is_handle_rt(&base_ty) {
                    self.err_at(
                        "opaque",
                        format!(
                            "{:?} is opaque: cannot read field '{}' through it",
                            base_ty, fname
                        ),
                    );
                    return Some(RType::Any);
                }
                match resolve_field(self, &base_ty, fname) {
                    Some(f) => {
                        self.gate_field_visibility(&base_ty, fname, &f);
                        f.ty
                    }
                    None => {
                        if base_ty != RType::Any {
                            self.err_at(
                                "name",
                                format!("no field '{}' on type {:?}", fname, base_ty),
                            );
                        }
                        RType::Any
                    }
                }
            }
            Expr::MethodCall(base, name, args) => {
                self.check_method_call(base, name, args, scope, RType::Any)
            }
            Expr::StructInit(name, fields) => self.check_struct_init(name, fields),
            Expr::Spawn(inner) => {
                let Expr::StructInit(name, fields) = &**inner else {
                    self.err_at("type", "spawn requires an actor initializer");
                    return None;
                };
                let _ = self.check_struct_init(name, fields);
                if !self.is_actor(name) {
                    self.err_at("type", format!("cannot spawn non-actor '{}'", name));
                }
                RType::Actor(name.clone())
            }
            Expr::List(items) => {
                let mut elem = RType::Any;
                for it in items {
                    let t = self.check_expr_inner(it, scope).unwrap_or(RType::Any);
                    // I2: a container cannot pin down a tag for `null`.
                    if t == RType::Handle(NULL_TAG.to_string()) {
                        self.err_at("type", "null in a list needs an annotated handle element");
                    }
                    if elem == RType::Any {
                        elem = t;
                    } else if !types_compatible(&elem, &t) {
                        self.err_at(
                            "type",
                            format!("heterogeneous list: {:?} vs {:?}", elem, t),
                        );
                    }
                }
                self.check_slot_storable(&elem, "container element type");
                RType::List(Box::new(elem))
            }
            Expr::Map(kvs) => {
                let mut kt = RType::Any;
                let mut vt = RType::Any;
                for (k, v) in kvs {
                    let kty = self.check_expr_inner(k, scope).unwrap_or(RType::Any);
                    if !matches!(kty, RType::Int | RType::Bool | RType::Str) {
                        self.err_at(
                            "type",
                            format!(
                                "map key type {:?} not supported (v1: Int, Bool, String)",
                                kty
                            ),
                        );
                    }
                    if kt == RType::Any {
                        kt = kty.clone();
                    } else if !types_compatible(&kt, &kty) {
                        self.err_at("type", format!("heterogeneous map keys: {:?} vs {:?}", kt, kty));
                    }
                    let vty = self.check_expr_inner(v, scope).unwrap_or(RType::Any);
                    if vt == RType::Any {
                        vt = vty.clone();
                    } else if !types_compatible(&vt, &vty) {
                        self.err_at("type", format!("heterogeneous map values: {:?} vs {:?}", vt, vty));
                    }
                }
                self.check_slot_storable(&vt, "container value type");
                RType::Map(Box::new(kt), Box::new(vt))
            }
            Expr::Index(base, idx) => {
                let bt = self.check_expr_inner(base, scope)?;
                self.check_expr_inner(idx, scope);
                match bt {
                    RType::List(inner) => *inner,
                    RType::Map(_, v) => *v,
                    RType::Option(inner) => *inner,
                    RType::Str => RType::Str,
                    _ => RType::Any,
                }
            }
            Expr::Range(_, _) => {
                self.err_at("type", "range expressions are only valid as loop iterables");
                RType::Any
            }
            Expr::Try(inner) => {
                let t = self.check_expr_inner(inner, scope);
                let unwrapped = match t {
                    Some(RType::Result(ok, _e)) => *ok,
                    Some(RType::Option(ok)) => *ok,
                    Some(RType::Any) | None => RType::Any,
                    Some(other) => {
                        self.err_at(
                            "result",
                            format!("'?' expects a Result/Option value, got {:?}", other),
                        );
                        RType::Any
                    }
                };
                match &self.cur_ret {
                    Some(rt) if matches!(rt, RType::Result(_, _) | RType::Option(_)) => {}
                    Some(_) => self.err_at(
                        "result",
                        "'?' cannot propagate from a method that does not return Result/Option",
                    ),
                    None => self.err_at(
                        "result",
                        "'?' cannot propagate from a method with no return type",
                    ),
                }
                unwrapped
            }
            Expr::TraitRef(inner, trait_name) => {
                let inner_ty = self.check_expr_inner(inner, scope)?;
                // Check that the inner type implements the trait
                let implements = self.trait_impls.get(trait_name)
                    .map(|impls| {
                        if let RType::Named(name) = &inner_ty {
                            impls.contains(name)
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !implements {
                    self.err_at(
                        "type",
                        format!("type {:?} does not implement trait '{}'", inner_ty, trait_name),
                    );
                }
                RType::TraitRef(trait_name.clone())
            }
        })
    }

    /// W3.3: the shared wrappers (SharedList/SharedMap/SharedQueue/Channel)
    /// are internally synchronized, so a threaded build may capture them
    /// mutably - their methods lock. Plain mutable state stays rejected (MT5).
    /// Generic instances encode their arguments in the name ("SharedMap[Str,
    /// Int]"), hence the bracket prefix match.
    fn is_shared_wrapper_type(ty: &RType) -> bool {
        match ty {
            RType::Named(n) => {
                ["SharedList", "SharedMap", "SharedQueue", "Channel"]
                    .iter()
                    .any(|w| n == w || n.starts_with(&format!("{}[", w)))
            }
            _ => false,
        }
    }

    /// Check a closure literal: resolve param types (annotation > expected),
    /// verify captures are capturable values (scalars plus List/Map/String
    /// since L8c), and check the body in a child scope. Returns the inferred
    /// `Func` type (with the observed body type).
    fn check_lambda(
        &mut self,
        lam: &LambdaDef,
        scope: &Scope,
        expected: Option<&[RType]>,
    ) -> Option<RType> {
        let mut param_tys: Vec<RType> = Vec::new();
        for (i, p) in lam.params.iter().enumerate() {
            let t = match &p.ty {
                Type::Named(n) if n == "Any" => match expected {
                    Some(ps) if i < ps.len() => ps[i].clone(),
                    _ => RType::Any,
                },
                other => RType::from_ast(other, &self.cur_target),
            };
            param_tys.push(t);
        }

        for fv in lam.free_vars() {
            // A builtin or extern fn used as a call target is lowered to a
            // direct call, not a captured slot; codegen filters the same way.
            if crate::symbols::is_builtin_call(&fv) || self.extern_fns.contains_key(&fv) {
                continue;
            }
            // `self` is the method receiver; capturing it by value into a
            // closure is not allowed (the closure would outlive the frame's
            // notion of self in surprising ways).
            if fv == "self" {
                self.err_at("lambda", format!("closure cannot capture '{}' of type {:?}", fv, RType::Named("self".to_string())));
                continue;
            }
            // Type/enum/state/struct names are paths, not values; they are
            // never captured (bind_pattern only binds lowercase locals).
            if fv.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) {
                continue;
            }
            match scope.lookup(&fv) {
                Some(v)
                    if self.threads > 1
                        && v.mutable
                        && !Self::is_shared_wrapper_type(&v.ty) =>
                {
                    self.err_at(
                        "threading",
                        format!(
                            "closure cannot capture mutable variable '{}' in a threaded build",
                            fv
                        ),
                    );
                }
                None => self.err_at("lambda", format!("unknown captured variable '{}'", fv)),
                // L8: closures may capture List/Map/String in addition to
                // scalars (ARC retain/release on the env block); L3 closure
                // values and I2 handles are one pointer wide, so they capture
                // as scalars too.
                Some(v)
                    if matches!(
                        v.ty,
                        RType::Int | RType::Float | RType::Bool | RType::Str | RType::List(_) | RType::Map(_, _) | RType::Handle(_) | RType::Func(_, _) | RType::Named(_)
                    ) => {}
                Some(v) => self.err_at(
                    "lambda",
                    format!(
                        "closure cannot capture '{}' of type {:?}",
                        fv, v.ty
                    ),
                ),
            }
        }

        let mut sub = Scope::new(Some(Box::new(scope.clone())));
        for (p, t) in lam.params.iter().zip(param_tys.iter()) {
            sub.push(p.name.clone(), t.clone(), false);
        }
        let target = self.cur_target.clone();

        let body_ty = match &lam.body {
            LambdaBody::Expr(e) => self.check_expr_inner(e, &sub).unwrap_or(RType::Any),
            LambdaBody::Block(stmts) => {
                let prev_ret = self.cur_ret.take();
                self.cur_ret = None;
                let closure_ret = lam
                    .ret_ty
                    .as_ref()
                    .map(|t| RType::from_ast(t, &self.cur_target));
                let inferring = closure_ret.is_none();
                let prev_infer = self.inferred_lambda_ret.take();
                if inferring {
                    self.inferred_lambda_ret = Some(RType::Any);
                }
                for s in stmts {
                    self.check_stmt(
                        s,
                        &mut sub,
                        closure_ret.as_ref().or(Some(&RType::Any)),
                        &target,
                        &None,
                    );
                }
                self.cur_ret = prev_ret;
                let body_ret = match &closure_ret {
                    Some(t) => t.clone(),
                    None => self.inferred_lambda_ret.take().unwrap_or(RType::Any),
                };
                self.inferred_lambda_ret = prev_infer;
                body_ret
            }
        };

        Some(RType::Func(param_tys, Box::new(body_ty)))
    }

    /// Check `args` against a `fn` prototype; lambda arguments are type-checked
    /// against their expected param type rather than in the generic loop.
    fn check_args(&mut self, args: &[Expr], params: &[RType], scope: &Scope) {
        if args.len() != params.len() {
            self.err_at(
                "type",
                format!(
                    "calling a closure: arity mismatch (expected {}, got {})",
                    params.len(),
                    args.len()
                ),
            );
            return;
        }
        for (i, (a, p)) in args.iter().zip(params.iter()).enumerate() {
            match a {
                Expr::Lambda(lam) => {
                    let _ = self.check_lambda(lam, scope, Some(&[p.clone()]));
                }
                other => {
                    let at = self.check_expr_inner(other, scope).unwrap_or(RType::Any);
                    if !types_compatible(p, &at) {
                        self.err_at(
                            "type",
                            format!("closure argument {}: expected {:?}, got {:?}", i, p, at),
                        );
                    }
                }
            }
        }
    }

    /// I3: check a call to an `extern "C"` fn. Out params (declared `out x: T`)
    /// demand an `out name` argument; the compiler allocates a slot of type T,
    /// passes its address, and binds `name` (a fresh local) for the following
    /// statements. Regular params are checked exactly like `check_args`.
    fn check_extern_call(
        &mut self,
        fname: &str,
        params: &[ParamInfo],
        args: &[Expr],
        scope: &Scope,
    ) {
        if args.len() != params.len() {
            self.err_at(
                "type",
                format!(
                    "extern fn '{}': arity mismatch (expected {}, got {})",
                    fname,
                    params.len(),
                    args.len()
                ),
            );
            return;
        }
        for (i, (a, p)) in args.iter().zip(params.iter()).enumerate() {
            if p.is_out {
                match a {
                    Expr::Out(n) => {
                        if scope.lookup(n).is_some() {
                            self.err_at(
                                "name",
                                format!("out '{}' is already bound in this scope", n),
                            );
                        }
                        self.out_bindings.push((n.clone(), p.ty.clone()));
                    }
                    _ => self.err_at(
                        "type",
                        format!(
                            "out param {} of '{}' needs an 'out name' argument, got a value",
                            i, fname
                        ),
                    ),
                }
            } else if let RType::Func(dp, dr) = &p.ty {
                let _ = dr;
                // I5: a C-callback param takes a closure literal whose
                // signature must match the declared `fn(...) -> R`.
                match a {
                    Expr::Lambda(lam) => {
                        if let Some(actual) = self.check_lambda(lam, scope, Some(dp)) {
                            if !types_compatible(&p.ty, &actual) {
                                self.err_at(
                                    "type",
                                    format!(
                                        "callback param {} of '{}': closure signature {:?} does not match declared {:?}",
                                        i, fname, actual, p.ty
                                    ),
                                );
                            }
                        }
                    }
                    other => {
                        // A callback param only ever materializes from a
                        // lambda literal — a first-class closure value has no
                        // static thunk to hand to C (curried/method callbacks
                        // are a later step).
                        let _ = other;
                        self.err_at(
                            "type",
                            format!(
                                "callback param {} of '{}' needs a closure literal, got a value",
                                i, fname
                            ),
                        );
                    }
                }
            } else {
                if let Expr::Out(n) = a {
                    self.err_at(
                        "type",
                        format!(
                            "param {} of '{}' is not an out param; 'out {}' is invalid there",
                            i, fname, n
                        ),
                    );
                } else {
                    match a {
                        Expr::Lambda(lam) => {
                            let _ = self.check_lambda(lam, scope, Some(&[p.ty.clone()]));
                        }
                        other => {
                            let at = self.check_expr_inner(other, scope).unwrap_or(RType::Any);
                            if !types_compatible(&p.ty, &at) {
                                self.err_at(
                                    "type",
                                    format!(
                                        "closure argument {}: expected {:?}, got {:?}",
                                        i, p.ty, at
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// Check a HOF closure argument and return its `Func` type (body checked
    /// against `expected` param types).
    fn check_hof_lambda(
        &mut self,
        arg: &Expr,
        expected: &[RType],
        scope: &Scope,
    ) -> Option<RType> {
        match arg {
            Expr::Lambda(lam) => self.check_lambda(lam, scope, Some(expected)),
            other => self.check_expr_inner(other, scope),
        }
    }

    /// Classify a `loop (k, v) in <iterable>` iterable. Beyond `Map` (the L8a
    /// case, binding key/value), a list method call `xs.enumerate()` binds
    /// `(Int, elem)` and `xs.zip(ys)` binds `(elemA, elemB)`. These are pair
    /// *views*, not first-class values, so only the pair-loop header accepts
    /// them — anywhere else `enumerate`/`zip` is an unknown method.
    fn check_pair_iterable(&mut self, iterable: &Expr, scope: &Scope) -> (RType, RType) {
        if let Expr::MethodCall(base, name, args) = iterable {
            if name == "enumerate" && args.is_empty() {
                let bt = self.check_expr_inner(base, scope).unwrap_or(RType::Any);
                if let RType::List(elem) = &bt {
                    return (RType::Int, (**elem).clone());
                }
                self.err_at(
                    "type",
                    format!("enumerate() requires a List, got {:?}", bt),
                );
                return (RType::Any, RType::Any);
            }
            if name == "zip" && args.len() == 1 {
                let bt = self.check_expr_inner(base, scope).unwrap_or(RType::Any);
                let ot = self.check_expr_inner(&args[0], scope).unwrap_or(RType::Any);
                if let (RType::List(a), RType::List(b)) = (&bt, &ot) {
                    return ((**a).clone(), (**b).clone());
                }
                self.err_at(
                    "type",
                    format!("zip() requires two Lists, got {:?} and {:?}", bt, ot),
                );
                return (RType::Any, RType::Any);
            }
        }
        let mty = self
            .check_expr(iterable, scope, None, &RType::Any, &None)
            .unwrap_or(RType::Any);
        match &mty {
            RType::Map(kt, vt) => ((**kt).clone(), (**vt).clone()),
            _ => {
                self.err_at(
                    "type",
                    format!("loop (k, v) iterates a Map, got {:?}", mty),
                );
                (RType::Any, RType::Any)
            }
        }
    }

    fn check_method_call(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Expr],
        scope: &Scope,
        _default_ret: RType,
    ) -> RType {
        let mut arg_tys: Vec<Option<RType>> = Vec::with_capacity(args.len());
        for a in args {
            if matches!(a, Expr::Lambda(_)) {
                arg_tys.push(None);
            } else {
                arg_tys.push(self.check_expr_inner(a, scope));
            }
        }
        let base_ty = self.check_expr_inner(base, scope).unwrap_or(RType::Any);

        if name == "transition" {
            self.check_transition(args);
            return RType::Empty;
        }

        if let Some(ret) = self.check_builtin_method(base, &base_ty, name, args, &arg_tys, scope) {
            return ret;
        }

        // L3: trait references - dynamic dispatch through vtable
        if let RType::TraitRef(trait_name) = &base_ty {
            return self.check_trait_method_call(trait_name, name, &arg_tys);
        }

        // Sealed builtins resolve their impl methods by receiver type just like
        // structs: Int -> "Int", Float -> "Float", String -> "String".
        let impl_key = match &base_ty {
            RType::Named(sn) => Some(sn.clone()),
            RType::Int => Some("Int".to_string()),
            RType::Float => Some("Float".to_string()),
            RType::Str => Some("String".to_string()),
            _ => None,
        };
        // Pull out owned method info so we don't hold an immutable borrow on
        // self.methods while calling the mutable check_impl_args below.
        let found = impl_key.as_ref().and_then(|k| {
            self.methods
                .get(k)
                .and_then(|ms| ms.iter().find(|m| m.name == name))
                .map(|m| (m.ret_ty.clone().unwrap_or(RType::Empty), m.clone()))
        });
        if let Some((ret, mi)) = found {
            self.check_impl_args(&mi, &arg_tys);
            if let RType::Named(sname) = &base_ty {
                self.gate_struct_visibility(sname);
            }
            return ret;
        }
        if base_ty != RType::Any {
            self.err_at("name", format!("no method '{}' on type {:?}", name, base_ty));
        }
        RType::Any
    }

    /// L3: Check a method call on a trait reference (dynamic dispatch).
    /// Look up the method in the trait definition and return its return type.
    fn check_trait_method_call(&mut self, trait_name: &str, method_name: &str, arg_tys: &[Option<RType>]) -> RType {
        let traits = self.traits.clone();
        let Some(trait_info) = traits.get(trait_name) else {
            self.err_at("name", format!("unknown trait '{}'", trait_name));
            return RType::Any;
        };

        // Find the method in the trait
        let Some(method) = trait_info.methods.iter().find(|m| m.name == method_name) else {
            self.err_at("name", format!("no method '{}' on trait '{}'", method_name, trait_name));
            return RType::Any;
        };

        // Check argument types (skip self parameter)
        let expected_params: Vec<_> = method.params.iter().skip(1).collect();
        if arg_tys.len() != expected_params.len() {
            self.err_at(
                "type",
                format!(
                    "method '{}::{}' expects {} arguments, got {}",
                    trait_name, method_name, expected_params.len(), arg_tys.len()
                ),
            );
            return RType::Any;
        }

        for (i, (param, arg_ty)) in expected_params.iter().zip(arg_tys.iter()).enumerate() {
            if let Some(arg_ty) = arg_ty {
                let param_ty = RType::from_ast(&param.ty, &RType::Any);
                if !types_compatible(&param_ty, arg_ty) {
                    self.err_at(
                        "type",
                        format!(
                            "arg {} of {}::{}: expected {:?}, got {:?}",
                            i, trait_name, method_name, param_ty, arg_ty
                        ),
                    );
                }
            }
        }

        // Return the method's return type
        method.ret_ty.as_ref()
            .map(|t| RType::from_ast(t, &RType::Any))
            .unwrap_or(RType::Empty)
    }

    /// Verify a method call's argument count and types against the method's
    /// own parameter list (the receiver is params[0]).
    fn check_impl_args(&mut self, m: &MethodInfo, arg_tys: &[Option<RType>]) {
        let expected = m.params.len().saturating_sub(1);
        if arg_tys.len() != expected {
            self.err_at(
                "type",
                format!(
                    "method '{}' expects {} argument(s), got {}",
                    m.name,
                    expected,
                    arg_tys.len()
                ),
            );
            return;
        }
        for (i, p) in m.params.iter().skip(1).enumerate() {
            let arg_ty = match arg_tys.get(i).and_then(|t| t.clone()) {
                Some(t) => t,
                None => continue, // lambda arg or untyped
            };
            if types_compatible(&p.ty, &arg_ty) {
                continue;
            }
            self.err_at(
                "type",
                format!(
                    "arg {} of {}: expected {:?}, got {:?}",
                    i, m.name, p.ty, arg_ty
                ),
            );
        }
    }

    fn check_builtin_method(
        &mut self,
        base: &Expr,
        base_ty: &RType,
        name: &str,
        args: &[Expr],
        arg_tys: &[Option<RType>],
        scope: &Scope,
    ) -> Option<RType> {
        match (base_ty, name) {
            (RType::Str, "length") if args.is_empty() => Some(RType::Int),
            // L3c: trim/split allocate (trim -> String, split -> List[String]); both
            // are inexpressible as pure Aegis because there is no substring or
            // list-construction primitive exposed to source.
            (RType::Str, "trim") if args.is_empty() => Some(RType::Str),
            (RType::Str, "split") if args.len() == 1 => {
                if let Some(Some(at)) = arg_tys.first() {
                    if at != &RType::Str {
                        self.err_at(
                            "type",
                            format!("split delimiter must be a String, got {:?}", at),
                        );
                    }
                }
                Some(RType::List(Box::new(RType::Str)))
            }
            // L3c: String.to_float can't be expressed in Aegis (no Int->Float
            // conversion, so a mantissa can't be accumulated from digits), so
            // like floor/sqrt it is a compiler builtin dispatching to a runtime
            // helper; the ok payload is a Float and the err payload a String.
            (RType::Str, "to_float") if args.is_empty() => {
                Some(RType::Result(Box::new(RType::Float), Box::new(RType::Str)))
            }
            (RType::Str, "to_int") if args.is_empty() => {
                Some(RType::Result(Box::new(RType::Int), Box::new(RType::Str)))
            }
            // L3b: floor/sqrt cannot be expressed in Aegis (no pow/round base
            // op), so they are compiler builtins — everything else in the math
            // stdlib (abs/min/max) is a real `impl Float` method.
            (RType::Float, "floor") if args.is_empty() => Some(RType::Float),
            (RType::Float, "sqrt") if args.is_empty() => Some(RType::Float),
            // M1: numeric conversions + transcendental math. Inexpressible in
            // Aegis (no Int<->Float cast, no libm), so compiler builtins like
            // floor/sqrt. Int.pow stays a real `impl Int` method (stdlib).
            (RType::Int, "to_float") if args.is_empty() => Some(RType::Float),
            (RType::Float, "to_int") if args.is_empty() => Some(RType::Int),
            // I1: explicit width conversions on any numeric receiver
            // (`to_i8()`, `to_u32()`, `to_f32()`, ...). The receiver may be a
            // sized type or the i64/f64 defaults; the target is the named
            // width. `to_int`/`to_float` also work from any numeric receiver.
            (recv, conv)
                if args.is_empty()
                    && is_numeric_rt(recv)
                    && matches!(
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
                    ) =>
            {
                Some(match conv {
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
                })
            }
            (RType::Float, "round")
            | (RType::Float, "ceil")
            | (RType::Float, "trunc")
            | (RType::Float, "sin")
            | (RType::Float, "cos")
            | (RType::Float, "tan")
            | (RType::Float, "log")
            | (RType::Float, "log10")
            | (RType::Float, "exp")
                if args.is_empty() =>
            {
                Some(RType::Float)
            }
            (RType::Float, "pow") if args.len() == 1 => {
                if let Some(Some(at)) = arg_tys.first() {
                    if at != &RType::Float {
                        self.err_at(
                            "type",
                            format!("pow exponent must be a Float, got {:?}", at),
                        );
                    }
                }
                Some(RType::Float)
            }
            // L6: fixed-decimal formatting. Inexpressible as pure Aegis (no
            // %.*f primitive), so a compiler builtin like floor/sqrt.
            (RType::Float, "format") if args.len() == 1 => {
                if let Some(Some(at)) = arg_tys.first() {
                    if !matches!(at, RType::Int | RType::Any) {
                        self.err_at(
                            "type",
                            format!("format digits must be an Int, got {:?}", at),
                        );
                    }
                }
                Some(RType::Str)
            }
            // L6: Int.pad(width) zero-pads a decimal string to `width`.
            (RType::Int, "pad") if args.len() == 1 => {
                if let Some(Some(at)) = arg_tys.first() {
                    if !matches!(at, RType::Int | RType::Any) {
                        self.err_at(
                            "type",
                            format!("pad width must be an Int, got {:?}", at),
                        );
                    }
                }
                Some(RType::Str)
            }
            (RType::List(_), "length") if args.is_empty() => Some(RType::Int),
            (RType::List(elem), "append") if args.len() == 1 => {
                self.check_slot_storable(elem, "container element type");
                if let Expr::Ident(n) = base {
                    if !scope.lookup(n).map(|v| v.mutable).unwrap_or(false) {
                        self.err_at("mut", format!("append requires mutable list '{}'", n));
                    }
                }
                Some(RType::Int)
            }
            (RType::List(elem), "pop") if args.is_empty() => {
                if let Expr::Ident(n) = base {
                    if !scope.lookup(n).map(|v| v.mutable).unwrap_or(false) {
                        self.err_at("mut", format!("pop requires mutable list '{}'", n));
                    }
                }
                Some((**elem).clone())
            }
            (RType::Map(_, _), "length") if args.is_empty() => Some(RType::Int),
            (RType::Map(_, vty), "get") if args.len() == 1 => Some(RType::Option(vty.clone())),
            (RType::Map(_, _), "contains") if args.len() == 1 => Some(RType::Bool),
            (RType::Map(_, vty), "insert") if args.len() == 2 => {
                self.check_slot_storable(vty, "container value type");
                if let Expr::Ident(n) = base {
                    if !scope.lookup(n).map(|v| v.mutable).unwrap_or(false) {
                        self.err_at("mut", format!("insert requires mutable map '{}'", n));
                    }
                }
                Some(RType::Int)
            }
            (RType::Map(_, _), "remove") if args.len() == 1 => {
                if let Expr::Ident(n) = base {
                    if !scope.lookup(n).map(|v| v.mutable).unwrap_or(false) {
                        self.err_at("mut", format!("remove requires mutable map '{}'", n));
                    }
                }
                Some(RType::Bool)
            }
            // M5: map enumeration + get_or, and list slice.
            (RType::Map(kty, _vty), "keys") if args.is_empty() => {
                Some(RType::List(kty.clone()))
            }
            (RType::Map(_kty, vty), "values") if args.is_empty() => {
                Some(RType::List(vty.clone()))
            }
            (RType::Map(_kty, vty), "get_or") if args.len() == 2 => {
                Some((**vty).clone())
            }
            (RType::List(elem), "get") if args.len() == 1 => Some(RType::Option(elem.clone())),
            (RType::List(elem), "slice") if args.len() == 2 => {
                for t in arg_tys.iter() {
                    if let Some(at) = t {
                        if !matches!(at, RType::Int | RType::Any) {
                            self.err_at(
                                "type",
                                format!("slice bounds must be Ints, got {:?}", at),
                            );
                        }
                    }
                }
                Some(RType::List(elem.clone()))
            }
            (RType::List(elem), "map") if args.len() == 1 => {
                let ex = (**elem).clone();
                let fty = self.check_hof_lambda(&args[0], &[ex.clone()], scope);
                let out = match &fty {
                    Some(RType::Func(_, r)) => (**r).clone(),
                    Some(other) if other == &RType::Any => RType::Any,
                    Some(other) => {
                        self.err_at(
                            "type",
                            format!("map expects a closure, got {:?}", other),
                        );
                        RType::Any
                    }
                    None => RType::Any,
                };
                Some(RType::List(Box::new(out)))
            }
            (RType::List(elem), "filter") if args.len() == 1 => {
                let ex = (**elem).clone();
                let fty = self.check_hof_lambda(&args[0], &[ex.clone()], scope);
                if let Some(RType::Func(_, r)) = &fty {
                    if !matches!(&**r, RType::Bool | RType::Any) {
                        self.err_at(
                            "type",
                            format!("filter predicate must return Bool, got {:?}", r),
                        );
                    }
                }
                Some(RType::List(Box::new(ex)))
            }
            (RType::List(elem), "fold") if args.len() == 2 => {
                let init_ty = self.check_expr_inner(&args[0], scope).unwrap_or(RType::Any);
                let ex = (**elem).clone();
                self.check_hof_lambda(&args[1], &[init_ty.clone(), ex], scope);
                Some(init_ty)
            }
            (RType::List(elem), "sort") if args.len() == 1 => {
                let ex = (**elem).clone();
                self.check_hof_lambda(&args[0], &[ex.clone(), ex.clone()], scope);
                Some(RType::List(Box::new(ex)))
            }
            (RType::List(elem), "join") if args.len() == 1 && matches!(&**elem, RType::Str) => {
                if let Some(Some(at)) = arg_tys.first() {
                    if at != &RType::Str {
                        self.err_at(
                            "type",
                            format!("join separator must be a String, got {:?}", at),
                        );
                    }
                }
                Some(RType::Str)
            }
            // L3: membership + shape queries over lists and fresh string forms.
            (RType::List(elem), "contains") if args.len() == 1 => {
                self.check_elem_arg("contains", &**elem, arg_tys.first().and_then(|t| t.clone()));
                Some(RType::Bool)
            }
            (RType::List(elem), "index_of") if args.len() == 1 => {
                self.check_elem_arg("index_of", &**elem, arg_tys.first().and_then(|t| t.clone()));
                Some(RType::Int)
            }
            (RType::List(elem), "reverse") if args.is_empty() => {
                Some(RType::List((**elem).clone().into()))
            }
            (RType::List(elem), "dedupe") if args.is_empty() => {
                Some(RType::List((**elem).clone().into()))
            }
            (RType::Str, "to_upper") | (RType::Str, "to_lower") if args.is_empty() => {
                Some(RType::Str)
            }
            (RType::Str, "index_of") if args.len() == 1 => {
                if let Some(Some(at)) = arg_tys.first() {
                    if !matches!(at, RType::Str | RType::Any) {
                        self.err_at(
                            "type",
                            format!("index_of argument must be a String, got {:?}", at),
                        );
                    }
                }
                Some(RType::Int)
            }
            (RType::Str, "substring") if args.len() == 2 => {
                for at in arg_tys.iter().flatten() {
                    if !matches!(at, RType::Int | RType::Any) {
                        self.err_at(
                            "type",
                            format!("substring bounds must be Ints, got {:?}", at),
                        );
                    }
                }
                Some(RType::Str)
            }
            (RType::Str, "byte_at") if args.len() == 1 => {
                for at in arg_tys.iter().flatten() {
                    if !matches!(at, RType::Int | RType::Any) {
                        self.err_at(
                            "type",
                            format!("byte_at index must be an Int, got {:?}", at),
                        );
                    }
                }
                Some(RType::Int)
            }
            (RType::Str, "char_count") if args.is_empty() => Some(RType::Int),
            (RType::Str, "char_at") if args.len() == 1 => {
                for at in arg_tys.iter().flatten() {
                    if !matches!(at, RType::Int | RType::Any) {
                        self.err_at(
                            "type",
                            format!("char_at index must be an Int, got {:?}", at),
                        );
                    }
                }
                Some(RType::Str)
            }
            (RType::Str, "byte_index_of_char") if args.len() == 1 => {
                for at in arg_tys.iter().flatten() {
                    if !matches!(at, RType::Str | RType::Any) {
                        self.err_at(
                            "type",
                            format!("byte_index_of_char argument must be a String, got {:?}", at),
                        );
                    }
                }
                Some(RType::Int)
            }
            (RType::Str, "to_lower_utf8") | (RType::Str, "to_upper_utf8") if args.is_empty() => {
                Some(RType::Str)
            }
            (RType::Str, "replace") if args.len() == 2 => {
                for at in arg_tys.iter().flatten() {
                    if !matches!(at, RType::Str | RType::Any) {
                        self.err_at(
                            "type",
                            format!("replace arguments must be Strings, got {:?}", at),
                        );
                    }
                }
                Some(RType::Str)
            }
            (RType::Str, "repeat") if args.len() == 1 => {
                if let Some(Some(at)) = arg_tys.first() {
                    if !matches!(at, RType::Int | RType::Any) {
                        self.err_at(
                            "type",
                            format!("repeat count must be an Int, got {:?}", at),
                        );
                    }
                }
                Some(RType::Str)
            }
            _ => None,
        }
    }

    /// L7b: a container slot is read back long after the frame that produced
    /// it. Enums and structs are heap-boxed by `to_slot64`, so any slot-
    /// encodable type (scalars, String, nested containers, enums, structs)
    /// may occupy one; only nothing is rejected here.
    fn check_slot_storable(&mut self, _ty: &RType, _what: &str) {}

    /// For List membership builtins, verify the argument's checked type
    /// matches the list element type.
    fn check_elem_arg(&mut self, name: &str, elem: &RType, at: Option<RType>) {
        let Some(at) = at else {
            return;
        };
        if at == RType::Any || types_compatible(elem, &at) {
            return;
        }
        self.err_at(
            "type",
            format!("{} element must be {:?}, got {:?}", name, elem, at),
        );
    }

    /// L6: validate a format specifier against the interpolated value's type.
    /// `f`/`g` need a Float, `d` an Int, `s` a String; precision needs Float.
    fn check_format_spec(&mut self, spec: &FormatSpec, t: &RType) {
        let ok_ty = match (spec.ty, t) {
            (SpecType::F, RType::Float) => true,
            (SpecType::D, RType::Int) => true,
            (SpecType::S, RType::Str) => true,
            // `g` (the implicit default) means `str(...)`, legal for any
            // str()-able scalar.
            (SpecType::G, RType::Int | RType::Float | RType::Bool | RType::Str) => true,
            _ => false,
        };
        if !ok_ty {
            self.err_at(
                "type",
                format!(
                    "format spec type '{}' requires a {}, got {:?}",
                    match spec.ty {
                        SpecType::F => "f",
                        SpecType::D => "d",
                        SpecType::S => "s",
                        SpecType::G => "g",
                    },
                    match spec.ty {
                        SpecType::F | SpecType::G => "Float",
                        SpecType::D => "Int",
                        SpecType::S => "String",
                    },
                    t
                ),
            );
        }
        if spec.precision.is_some() && !matches!(t, RType::Float) {
            self.err_at(
                "type",
                format!("format precision requires a Float, got {:?}", t),
            );
        }
    }

    fn check_transition(&mut self, args: &[Expr]) {
        let some_variant = args.first().and_then(|a| match a {
            Expr::Ident(path) => Some(path.clone()),
            _ => None,
        });
        let Some(path) = some_variant else {
            self.err_at("state", "transition requires a State::Variant argument");
            return;
        };
        // 1. transitions are only legal inside a state-gated impl
        let Some(gate) = self.current_gate.clone() else {
            self.err_at(
                "state",
                "transition() is only allowed inside a state-gated impl (@ State or @ State::Variant)",
            );
            return;
        };
        let (state, variant) = match path.split_once("::") {
            Some(pair) => pair,
            None => {
                self.err_at(
                    "state",
                    "transition target must be a State::Variant (e.g. State::Paid)",
                );
                return;
            }
        };
        // 2. the state and variant must exist
        let gated_state = gate.split_once("::").map(|(s, _)| s).unwrap_or(gate.as_str());
        if gated_state != state {
            self.err_at(
                "state",
                format!("transition to '{}' leaves gated state '{}'", path, gated_state),
            );
            return;
        }
        let Some(info) = self.states.get(state) else {
            self.err_at("state", format!("unknown state '{}' in transition target", state));
            return;
        };
        if !info.variants.iter().any(|v| v == variant) {
            self.err_at("state", format!("state '{}' has no variant '{}'", state, variant));
        }
    }

    fn check_struct_init(&mut self, name: &str, fields: &[(String, Expr)]) -> RType {
        // Check trait bounds for generic struct instantiations
        if let Some((base_name, type_args)) = crate::monomorphize::parse_generic_name(name) {
            self.check_type_bounds(&base_name, &type_args);
        }

        let Some(info) = self.structs.get(name).or_else(|| {
            // For generic instantiations, look up the base struct
            crate::monomorphize::parse_generic_name(name)
                .and_then(|(base, _)| self.structs.get(&base).map(|s| (base, s)))
                .map(|(_, s)| s)
        }) else {
            self.err_at("name", format!("unknown struct '{}'", name));
            return RType::Any;
        };
        let module = info.module.clone();
        let visibility = info.visibility.clone();
        let field_vis: Vec<(String, Visibility)> = info
            .fields
            .iter()
            .map(|f| (f.name.clone(), f.visibility.clone()))
            .collect();

        let cross_module = module != self.cur_module;
        if cross_module && visibility != Visibility::Public {
            self.err_at(
                "visibility",
                format!(
                    "struct '{}' is private to module '{}'",
                    name,
                    Self::module_display(&module)
                ),
            );
        }
        let unknown: Vec<&str> = fields
            .iter()
            .filter(|(fname, _)| !field_vis.iter().any(|(n, _)| n == fname))
            .map(|(fname, _)| fname.as_str())
            .collect();
        for fname in unknown {
            self.err_at("name", format!("struct '{}' has no field '{}'", name, fname));
        }
        if cross_module && visibility == Visibility::Public {
            for (fname, _) in fields {
                if let Some((_, fvis)) = field_vis.iter().find(|(n, _)| n == fname) {
                    if *fvis != Visibility::Public {
                        self.err_at(
                            "visibility",
                            format!(
                                "field '{}' of struct '{}' is private to module '{}'",
                                fname,
                                name,
                                Self::module_display(&module)
                            ),
                        );
                    }
                }
            }
        }
        RType::Named(name.to_string())
    }

    /// L4a: Check that type arguments satisfy the trait bounds of a generic definition.
    /// `base_name` is the generic struct/trait/method name (without type args).
    /// `type_args` are the concrete type arguments.
    fn check_type_bounds(&mut self, base_name: &str, type_args: &[String]) {
        // Get the type parameters with bounds from the struct definition
        let ty_params = if let Some(info) = self.structs.get(base_name) {
            info.ty_params.clone()
        } else {
            return; // Unknown struct, will be caught elsewhere
        };

        // Check each type argument against its bounds
        for (i, arg) in type_args.iter().enumerate() {
            if i >= ty_params.len() {
                break;
            }
            let param = &ty_params[i];
            for bound in &param.bounds {
                // Check if the type argument implements the required trait
                let implements = self
                    .trait_impls
                    .get(bound)
                    .map(|impls| impls.contains(arg))
                    .unwrap_or(false);
                if !implements {
                    self.err_at(
                        "type",
                        format!(
                            "type '{}' does not implement trait '{}' required by bound on '{}'",
                            arg, bound, param.name
                        ),
                    );
                }
            }
        }
    }

    fn resolve_ident(&mut self, name: &str, scope: &Scope) -> RType {
        match scope.lookup(name) {
            Some(v) => v.ty.clone(),
            None => {
                if let Some((state, variant)) = name.split_once("::") {
                    if let Some(info) = self.states.get(state) {
                        if info.variants.iter().any(|v| v == variant) {
                            return RType::Named(state.to_string());
                        }
                        self.err_at(
                            "state",
                            format!("state '{}' has no variant '{}'", state, variant),
                        );
                        return RType::Any;
                    }
                    // L7: `Shape::Empty` — a unit enum variant used as a value.
                    if let Some(info) = self.enums.get(state) {
                        if info.variants.iter().any(|v| v.name == variant) {
                            return RType::Named(state.to_string());
                        }
                        self.err_at(
                            "type",
                            format!("enum '{}' has no variant '{}'", state, variant),
                        );
                        return RType::Any;
                    }
                    self.err_at("state", format!("unknown state '{}'", state));
                    RType::Any
                } else {
                    if let Some(v) = self.globals.get(name) {
                        return v.ty.clone();
                    }
                    if let Some(t) = self.consts.get(name) {
                        return t.clone();
                    }
                    self.err_at("name", format!("undefined variable '{}'", name));
                    RType::Any
                }
            }
        }
    }

    /// print/println/str accept exactly one scalar argument (or one of unknown
    /// type, which is silently propagated).
    fn check_printable(&mut self, args: &[Expr], name: &str, scope: &Scope) {
        if args.len() != 1 {
            self.err_at(
                "type",
                format!("{} takes exactly one argument, got {}", name, args.len()),
            );
            return;
        }
        match self.check_expr_inner(&args[0], scope) {
            None | Some(RType::Any) => {}
            Some(t) if is_numeric_rt(&t) || t == RType::Bool || t == RType::Str => {}
            Some(t) => self.err_at("type", format!("cannot {} a {:?} value", name, t)),
        }
    }

    fn check_binary(&mut self, op: &BinaryOp, lt: &RType, rt: &RType) -> RType {
        use BinaryOp::*;
        let numeric = matches!(op, Add | Sub | Mul | Div | Mod);
        let bitwise = matches!(op, Band | Bor | Bxor | Shl | Shr);
        let comparison = matches!(op, Eq | Ne | Lt | Lte | Gt | Gte);
        let logical = matches!(op, And | Or);

        if logical {
            if *lt == RType::Bool && *rt == RType::Bool {
                return RType::Bool;
            }
            self.err_at(
                "type",
                format!("logical op {:?} needs Bool operands, got {:?} and {:?}", op, lt, rt),
            );
            return RType::Any;
        }
        if numeric {
            if matches!(op, Add) && lt == &RType::Str && rt == &RType::Str {
                return RType::Str;
            }
            // I1: any same-width numeric pair (i64 Int, f64 Float, or a sized
            // i8..u64/f32) performs arithmetic at that width.
            if lt == rt && is_numeric_rt(lt) {
                return lt.clone();
            }
            self.err_at(
                "type",
                format!(
                    "arithmetic op {:?} needs matching numeric operands, got {:?} and {:?}",
                    op, lt, rt
                ),
            );
            return RType::Any;
        }
        if bitwise {
            // Bitwise ops are integer-only and width-exact; a bare literal
            // operand already adopted the other side's width above.
            if lt == rt && is_int_rt(lt) {
                return lt.clone();
            }
            self.err_at(
                "type",
                format!(
                    "bitwise op {:?} needs matching integer operands, got {:?} and {:?}",
                    op, lt, rt
                ),
            );
            return RType::Any;
        }
        if comparison {
            // I2: handles compare by identity, and `null` is comparable to any
            // handle. Ordering is rejected - `<` on a pointer is meaningless.
            if let (RType::Handle(a), RType::Handle(b)) = (lt, rt) {
                let same_or_null = a == b || a == NULL_TAG || b == NULL_TAG;
                if matches!(op, Eq | Ne) && same_or_null {
                    return RType::Bool;
                }
                self.err_at(
                    "type",
                    if same_or_null {
                        format!("cannot order handles with {:?}", op)
                    } else {
                        format!("cannot compare {:?} with {:?}", lt, rt)
                    },
                );
                return RType::Any;
            }
            if lt == rt || *lt == RType::Any || *rt == RType::Any {
                return RType::Bool;
            }
            self.err_at("type", format!("cannot compare {:?} with {:?}", lt, rt));
            return RType::Any;
        }
        RType::Any
    }
}

fn event_expr_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Call(callee, _) => match &**callee {
            Expr::Ident(n) => Some(n.clone()),
            _ => None,
        },
        Expr::Ident(n) => Some(n.clone()),
        _ => None,
    }
}

fn is_numeric_rt(rt: &RType) -> bool {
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

fn is_int_rt(rt: &RType) -> bool {
    matches!(
        rt,
        RType::Int
            | RType::I8
            | RType::I16
            | RType::I32
            | RType::U8
            | RType::U16
            | RType::U32
            | RType::U64
    )
}

fn types_compatible(declared: &RType, actual: &RType) -> bool {
    if declared == actual {
        return true;
    }
    match (declared, actual) {
        (RType::Any, _) | (_, RType::Any) => true,
        // I1: the i64/f64 defaults are compatible with any sized width in a
        // declared context (`let x: i32 = 5`, `let y: f32 = 1.5`). This is
        // literal ergonomics; explicit widening/narrowing between sized types
        // still requires `as`/`to_*()`.
        (RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32 | RType::U64,
            RType::Int) => true,
        (RType::F32, RType::Float) => true,
        (RType::List(d), RType::List(a)) => types_compatible(d, a),
        (RType::Map(dk, dv), RType::Map(ak, av)) => {
            types_compatible(dk, ak) && types_compatible(dv, av)
        }
        (RType::Option(d), RType::Option(a)) => types_compatible(d, a),
        (RType::Func(dp, dr), RType::Func(ap, ar)) => {
            dp.len() == ap.len()
                && dp.iter().zip(ap.iter()).all(|(a, b)| types_compatible(a, b))
                && types_compatible(dr, ar)
        }
        // Actor handles match only when they refer to the same actor type.
        (RType::Actor(a), RType::Actor(b)) => a == b,
        // I2: `null` fits any handle, but a tagged handle never fits another.
        (RType::Handle(_), RType::Handle(actual_tag)) if actual_tag == NULL_TAG => true,
        _ => false,
    }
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

fn stmt_pos(stmt: &Stmt) -> (usize, usize) {
    match stmt {
        Stmt::Let(l) => (l.line, l.col),
        Stmt::Assign(a) => (a.line, a.col),
        Stmt::If(f) => (f.line, f.col),
        Stmt::Loop(l) => (l.line, l.col),
        Stmt::Match(ms) => (ms.line, ms.col),
        Stmt::Emit(e) => (e.line, e.col),
        Stmt::On(o) => (o.line, o.col),
        Stmt::Expr(_e, _id, line, col) => (*line, *col),
        Stmt::Return(_, _, line, col) => (*line, *col),
        Stmt::Break | Stmt::Continue | Stmt::Transition(_) => (0, 0),
        Stmt::Region(r) => (r.line, r.col),
    }
}

fn stmt_node_id(stmt: &Stmt) -> Option<NodeId> {
    match stmt {
        Stmt::Let(l) => Some(l.id),
        Stmt::Assign(a) => Some(a.id),
        Stmt::If(f) => Some(f.id),
        Stmt::Loop(l) => Some(l.id),
        Stmt::Match(ms) => Some(ms.id),
        Stmt::Emit(e) => Some(e.id),
        Stmt::On(o) => Some(o.id),
        Stmt::Expr(_e, id, _line, _col) => Some(*id),
        Stmt::Return(_v, id, _line, _col) => Some(*id),
        Stmt::Break | Stmt::Continue | Stmt::Transition(_) => None,
        Stmt::Region(r) => Some(r.id),
    }
}

#[derive(Debug, Clone)]
struct ResolvedField {
    ty: RType,
    mutable: bool,
    visibility: Visibility,
}

fn resolve_field(analyzer: &Analyzer, base: &RType, fname: &str) -> Option<ResolvedField> {
    if let RType::Named(name) = base {
        if fname == "state" {
            if let Some(Some(gate)) = analyzer.impl_gates.get(name) {
                let state = gate.split("::").next().unwrap_or("").to_string();
                return Some(ResolvedField {
                    ty: RType::Named(state),
                    mutable: false,
                    visibility: Visibility::Public,
                });
            }
        }
        if let Some(info) = analyzer.structs.get(name) {
            return info
                .fields
                .iter()
                .find(|f| f.name == fname)
                .map(|f| ResolvedField {
                    ty: f.ty.clone(),
                    mutable: f.mutable,
                    visibility: f.visibility.clone(),
                });
        }
    }
    None
}
