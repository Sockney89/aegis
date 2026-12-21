//! S5: the live symbol table and reference collector.
//!
//! The table is the streaming compiler's incremental registry of *definitions*:
//! structs, states (and their variants), impl methods, and module tags. It only
//! grows; never forgets. A reference `SymRef` collected from an AST item is
//! `resolves`-checked against the table so a stream can answer "is this symbol
//! defined yet?" at every ingest without re-running full semantic analysis.
//!
//! Lookups that fail produce an *unresolved placeholder*: non-fatal while the
//! stream is live (SUSPENDED), promoted to a hard error only at end-of-source
//! (S5 `stream.rs` `eos`). The table deliberately mirrors analysis semantics:
//! builtin types/STATUS methods are never "missing", and method names register
//! under their impl target struct as soon as the impl chunk arrives, so a
//! method call on `self` resolves the moment its defining impl is seen.

use crate::ast::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Builtin type names that never need a definition (never emitted as refs).
pub const BUILTIN_TYPES: &[&str] = &[
    "Int",
    "Float",
    "String",
    // Str names the same type as String in annotations (docs/language/types.md).
    "Str",
    "Bool",
    "Empty",
    "Error",
    "Self",
    // I1: sized widths are compiler-provided scalar types.
    "i8",
    "i16",
    "i32",
    "u8",
    "u16",
    "u32",
    "u64",
    "f32",
];

/// Builtin / pseudo method names. These are suppressed as unresolved refs only
/// when the receiver is a sealed builtin type (see `walk_expr`'s MethodCall arm),
/// i.e. `self` inside `impl Int/Float/String`; the names are compiler builtins
/// (floor/sqrt/to_float/...) or sealed-builtin impl methods. A same-named method
/// on a user struct is still tracked and resolved normally.
pub const BUILTIN_METHODS: &[&str] = &[
    "length",
    "append",
    "pop",
    "insert",
    "remove",
    "contains",
    "transition",
    "abs",
    "min",
    "max",
    "floor",
    "sqrt",
    "to_float",
    "to_int",
    "round",
    "ceil",
    "trunc",
    "pow",
    "sin",
    "cos",
    "tan",
    "log",
    "log10",
    "exp",
    "format",
    "pad",
    "starts_with",
    "ends_with",
    "trim",
    "split",
    "join",
    "index_of",
    "substring",
    "byte_at",
    "replace",
];

/// Compiler builtin free-function names. Calls to these are lowered straight to
/// runtime helpers (never resolved through the lexical scope), so a closure's
/// free-variable pass must not mistake the call target for a captured slot.
pub const BUILTIN_CALLS: &[&str] = &[
    "print",
    "println",
    "str",
    "argc",
    "arg",
    "read_file",
    "write_file",
    "file_exists",
    "read_line",
    "list_dir",
    "now_ms",
    "rand_seed",
    "rand_int",
    "rand_float",
    "send",
    "actor_id",
    "hash",
    "str_from_chars",
    "str_to_int",
    "secure_rand",
    "io_watch",
    "io_unwatch",
    "sleep",
];

/// Whether `name` is a compiler builtin free function (see `BUILTIN_CALLS`).
pub fn is_builtin_call(name: &str) -> bool {
    BUILTIN_CALLS.contains(&name)
}

/// A symbol reference collected from an item: the smallest unit the live table
/// can answer "defined yet?" for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SymRef {
    /// A named struct type use (`Type::Named`, struct-init, impl target).
    Type(String),
    /// A `State::Variant` (or bare `State`) reference.
    /// `variant: None` means the state itself is referenced, not a variant.
    State { state: String, variant: Option<String> },
    /// A method call on a statically-known receiver (`self.<name>()` or a
    /// named-struct-typed parameter/on-handler binding).
    Method { on: String, name: String },
    /// `import @<module>` — resolves once an `@module <name>` tag arrives.
    Module(String),
}

impl SymRef {
    /// Stable category label used for diagnostics and the SUSPENDED missing list.
    pub fn kind(&self) -> &'static str {
        match self {
            SymRef::Type(_) => "type",
            SymRef::State { .. } => "state",
            SymRef::Method { .. } => "method",
            SymRef::Module(_) => "module",
        }
    }

    /// Display name (symbol part, without the category), e.g. `S.pow()`.
    pub fn symbol(&self) -> String {
        match self {
            SymRef::Type(n) => n.clone(),
            SymRef::State { state, variant } => match variant {
                Some(v) => format!("{}::{}", state, v),
                None => state.clone(),
            },
            SymRef::Method { on, name } => format!("{}.{}()", on, name),
            SymRef::Module(m) => format!("@{}", m),
        }
    }

    /// Dedup key for the missing-implementation list.
    pub fn key(&self) -> (String, String) {
        (self.kind().to_string(), self.symbol())
    }
}

/// A reference + the best position we can attribute it to (the enclosing
/// statement line/col and NodeID, since expressions do not yet carry spans).
#[derive(Debug, Clone)]
pub struct RefSite {
    pub reference: SymRef,
    pub line: usize,
    pub col: usize,
    pub node: Option<NodeId>,
}

/// The live registry of definitions. Grows monotonically across ingests.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SymbolTable {
    pub structs: HashSet<String>,
    pub states: HashMap<String, HashSet<String>>,
    /// L7: enum name -> variant names (same `Enum::Variant` path shape as states).
    pub enums: HashMap<String, HashSet<String>>,
    pub methods: HashMap<String, HashSet<String>>,
    pub modules: HashSet<String>,
    /// Generic type-parameter names (`T`, `K`, ...). A `Type::Named` reference
    /// to one of these resolves — a type parameter is not a struct.
    #[serde(default)]
    pub type_params: HashSet<String>,
}

impl SymbolTable {
    /// Registers every definition introduced by one top-level item. Method
    /// names are registered under their impl target even if the struct has not
    /// been seen yet (declaration-before-use is not guaranteed mid-edit).
    pub fn register_item(&mut self, item: &Item) {
        match item {
            Item::ModuleTag(m) => {
                self.modules.insert(m.name.clone());
            }
            Item::Struct(s) => {
                self.structs.insert(generic_base(&s.name).to_string());
                for tp in &s.ty_params {
                    self.type_params.insert(tp.name.clone());
                }
            }
            Item::State(s) => {
                self.states
                    .entry(s.name.clone())
                    .or_default()
                    .extend(s.variants.clone());
            }
            Item::Enum(e) => {
                self.enums
                    .entry(e.name.clone())
                    .or_default()
                    .extend(e.variants.iter().map(|v| v.name.clone()));
            }
            Item::Impl(im) => {
                let base = generic_base(&im.target).to_string();
                for a in generic_args(&im.target) {
                    self.type_params.insert(a);
                }
                for m in &im.methods {
                    for tp in &m.ty_params {
                        self.type_params.insert(tp.name.clone());
                    }
                }
                self.methods
                    .entry(base)
                    .or_default()
                    .extend(im.methods.iter().map(|m| m.name.clone()));
            }
            Item::Import(_) => {}
            // A const is a value symbol resolved by the semantic layer; bare
            // value identifiers never enter the reference graph, so there is
            // nothing to register for the unresolved stream.
            Item::Const(_) => {}
            Item::Global(_) => {}
            // Trait declarations introduce no callable symbols in v1: their
            // methods have no bodies and resolve only through a struct's
            // `impl Trait for S`, which registers the real methods.
            Item::Trait(_) => {}
            // Extern function declarations are resolved at link time; they
            // don't introduce symbols into the Aegis symbol table.
            Item::ExternFn(_) => {}
            // Export fns are value symbols resolved by the semantic layer (as
            // with consts, bare value identifiers never enter the reference
            // graph), so nothing to register for the unresolved stream.
            Item::ExportFn(_) => {}
        }
    }

    /// Whether a symbol reference can currently be satisfied.
    pub fn resolves(&self, r: &SymRef) -> bool {
        match r {
            SymRef::Type(n) => {
                // Sealed builtin impl targets (impl Int/Float/String) resolve
                // without a struct definition, and a generic type parameter
                // (`T`, `K`, ...) is not a struct either.
                self.structs.contains(n)
                    || self.enums.contains_key(n)
                    || BUILTIN_TYPES.contains(&n.as_str())
                    || self.type_params.contains(n)
            }
            SymRef::State { state, variant } => match self.states.get(state) {
                Some(vs) => variant.as_ref().map(|v| vs.contains(v)).unwrap_or(true),
                None => match self.enums.get(state) {
                    Some(vs) => variant.as_ref().map(|v| vs.contains(v)).unwrap_or(true),
                    None => false,
                },
            },
            SymRef::Method { on, name } => self
                .methods
                .get(on)
                .map(|ms| ms.contains(name))
                .unwrap_or(false),
            SymRef::Module(m) => self.modules.contains(m),
        }
    }
}

/// Collects every symbol reference in one top-level item, with positions.
pub fn collect_refs(item: &Item) -> Vec<RefSite> {
    let mut out = Vec::new();
    match item {
        Item::ModuleTag(_) => {}
        Item::Import(i) => out.push(RefSite {
            reference: SymRef::Module(i.module.clone()),
            line: i.line,
            col: i.col,
            node: None,
        }),
        Item::Struct(s) => {
            let pos = (s.line, s.col);
            for f in &s.fields {
                walk_type(&f.ty, pos, None, &mut out);
            }
        }
        Item::State(_) => {}
        Item::Enum(e) => {
            let pos = (e.line, e.col);
            for v in &e.variants {
                for f in &v.fields {
                    walk_type(f, pos, None, &mut out);
                }
            }
        }
        Item::Const(_) => {}
        Item::Global(_) => {}
        Item::Trait(_) => {}
        Item::ExternFn(_) => {}
        Item::ExportFn(e) => {
            // The function's own name never becomes a body reference; params
            // and return type are walked like a method signature, and the body
            // resolves receivers from named-struct params (none, in v1, since
            // export params are scalars) — struct types still get collected.
            let pos = (e.line, e.col);
            for p in &e.params {
                walk_type(&p.ty, pos, None, &mut out);
            }
            if let Some(t) = &e.ret_ty {
                walk_type(t, pos, None, &mut out);
            }
            let mut r = HashMap::new();
            for p in &e.params {
                if let Some(n) = named_struct_ty(&p.ty) {
                    r.insert(p.name.clone(), n);
                }
            }
            for s in &e.body {
                walk_stmt(s, &mut r, pos, None, &mut out);
            }
        }
        Item::Impl(im) => {
            out.push(RefSite {
                reference: SymRef::Type(generic_base(&im.target).to_string()),
                line: im.line,
                col: im.col,
                node: None,
            });
            if let Some(gate) = &im.state {
                let (state, variant) = match gate.split_once("::") {
                    Some((a, b)) => (a.to_string(), Some(b.to_string())),
                    None => (gate.clone(), None),
                };
                out.push(RefSite {
                    reference: SymRef::State { state, variant },
                    line: im.line,
                    col: im.col,
                    node: None,
                });
            }
            for m in &im.methods {
                let mpos = (m.line, m.col);
                let node = Some(m.id);
                for p in &m.params {
                    walk_type(&p.ty, mpos, node, &mut out);
                }
                if let Some(t) = &m.ret_ty {
                    walk_type(t, mpos, node, &mut out);
                }
                // self is the impl target; named-struct-typed params are
                // additional receivers we can resolve method calls on mid-stream.
                let mut r = HashMap::new();
                r.insert("self".to_string(), generic_base(&im.target).to_string());
                for p in &m.params {
                    if let Some(n) = named_struct_ty(&p.ty) {
                        r.insert(p.name.clone(), n);
                    }
                }
                if let Some(req) = &m.requires {
                    walk_expr(req, &mut r, mpos, node, &mut out);
                }
                if let Some(ens) = &m.ensures {
                    walk_expr(ens, &mut r, mpos, node, &mut out);
                }
                for s in &m.body {
                    walk_stmt(s, &mut r, mpos, node, &mut out);
                }
            }
        }
    }
    out
}

fn named_struct_ty(ty: &Type) -> Option<String> {
    match ty {
        Type::Named(n) if !BUILTIN_TYPES.contains(&n.as_str()) => Some(generic_base(n).to_string()),
        _ => None,
    }
}

/// The base name of a possibly-generic type name: `Stack[Int]` -> `Stack`.
fn generic_base(name: &str) -> &str {
    match name.split_once('[') {
        Some((base, _)) => base,
        None => name,
    }
}

/// The type arguments of a possibly-generic type name: `Stack[Int, Str]` ->
/// `["Int", "Str"]`.
fn generic_args(name: &str) -> Vec<String> {
    match name.split_once('[') {
        Some((_, rest)) => rest
            .trim_end_matches(']')
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => Vec::new(),
    }
}

fn split_path(s: &str) -> Option<(&str, Option<&str>)> {
    s.split_once("::").map(|(a, b)| (a, Some(b)))
}

fn walk_type(ty: &Type, pos: (usize, usize), node: Option<NodeId>, out: &mut Vec<RefSite>) {
    match ty {
        Type::Named(n) => {
            if !BUILTIN_TYPES.contains(&n.as_str()) {
                out.push(RefSite { reference: SymRef::Type(generic_base(n).to_string()), line: pos.0, col: pos.1, node });
            }
        }
        Type::Option(t) | Type::List(t) => walk_type(t, pos, node, out),
        // I2: a phantom tag is not a type reference.
        Type::Handle(_) => {}
        Type::Result(t, e) => {
            walk_type(t, pos, node, out);
            walk_type(e, pos, node, out);
        }
        Type::Map(k, v) => {
            walk_type(k, pos, node, out);
            walk_type(v, pos, node, out);
        }
        Type::Func(params, ret) => {
            for p in params {
                walk_type(p, pos, node, out);
            }
            walk_type(ret, pos, node, out);
        }
        Type::TraitRef(name) => {
            out.push(RefSite { reference: SymRef::Type(name.clone()), line: pos.0, col: pos.1, node });
        }
    }
}

fn walk_stmt(
    stmt: &Stmt,
    receivers: &mut HashMap<String, String>,
    fallback: (usize, usize),
    fallback_node: Option<NodeId>,
    out: &mut Vec<RefSite>,
) {
    match stmt {
        Stmt::Let(l) => {
            let pos = (l.line, l.col);
            let node = Some(l.id);
            // A struct-literal binding (or an explicit Named annotation) is a
            // receiver we can resolve method calls on mid-stream, exactly like
            // a named-struct-typed parameter (`s.add(...)` where `let s = S {...}`).
            if let Some(t) = &l.ty {
                walk_type(t, pos, node, out);
                if let Some(n) = named_struct_ty(t) {
                    receivers.insert(l.name.clone(), n);
                }
            }
            if let Expr::StructInit(init_name, _) = &l.value {
                receivers.insert(l.name.clone(), generic_base(init_name).to_string());
            }
            walk_expr(&l.value, receivers, pos, node, out);
        }
        Stmt::Assign(a) => {
            let pos = (a.line, a.col);
            let node = Some(a.id);
            walk_expr(&a.target, receivers, pos, node, out);
            walk_expr(&a.value, receivers, pos, node, out);
        }
        Stmt::Return(e, id, line, col) => {
            let pos = (*line, *col);
            let node = Some(*id);
            if let Some(e) = e {
                walk_expr(e, receivers, pos, node, out);
            }
        }
        Stmt::Emit(e) => {
            let pos = (e.line, e.col);
            let node = Some(e.id);
            walk_expr(&e.event, receivers, pos, node, out);
        }
        Stmt::On(o) => {
            let pos = (o.line, o.col);
            let node = Some(o.id);
            for p in &o.params {
                walk_type(&p.ty, pos, node, out);
            }
            let mut r = receivers.clone();
            for p in &o.params {
                if let Some(n) = named_struct_ty(&p.ty) {
                    r.insert(p.name.clone(), n);
                }
            }
            for s in &o.body {
                walk_stmt(s, &mut r, pos, node, out);
            }
        }
        Stmt::Loop(l) => {
            let pos = (l.line, l.col);
            let node = Some(l.id);
            if let Some(it) = &l.iterable {
                walk_expr(it, receivers, pos, node, out);
            }
            for s in &l.body {
                walk_stmt(s, receivers, pos, node, out);
            }
        }
        Stmt::If(f) => {
            let pos = (f.line, f.col);
            let node = Some(f.id);
            walk_expr(&f.condition, receivers, pos, node, out);
            for s in &f.then_body {
                walk_stmt(s, receivers, pos, node, out);
            }
            if let Some(e) = &f.else_body {
                for s in e {
                    walk_stmt(s, receivers, pos, node, out);
                }
            }
        }
        Stmt::Match(ms) => {
            let pos = (ms.line, ms.col);
            let node = Some(ms.id);
            walk_expr(&ms.value, receivers, pos, node, out);
            for arm in &ms.arms {
                for pat in arm.all_patterns() {
                    walk_expr(pat, receivers, pos, node, out);
                }
                for s in &arm.body {
                    walk_stmt(s, receivers, pos, node, out);
                }
            }
        }
        Stmt::Expr(e, id, line, col) => {
            let pos = (*line, *col);
            let node = Some(*id);
            walk_expr(e, receivers, pos, node, out);
        }
        Stmt::Transition(e) => {
            // No dedicated statement span: fall back to the method's position.
            walk_expr(e, receivers, fallback, fallback_node, out);
        }
        Stmt::Break | Stmt::Continue => {}
        Stmt::Region(r) => {
            let pos = (r.line, r.col);
            let node = Some(r.id);
            for s in &r.body {
                walk_stmt(s, receivers, pos, node, out);
            }
        }
    }
}

fn walk_expr(
    expr: &Expr,
    receivers: &mut HashMap<String, String>,
    pos: (usize, usize),
    node: Option<NodeId>,
    out: &mut Vec<RefSite>,
) {
    match expr {
        Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null | Expr::Out(_) => {}
        Expr::Interp(parts) => {
            for part in parts {
                if let InterpPart::Expr(hole, _) = part {
                    walk_expr(hole, receivers, pos, node, out);
                }
            }
        }
        Expr::Ident(name) => {
            if let Some((state, variant)) = split_path(name) {
                out.push(RefSite {
                    reference: SymRef::State {
                        state: state.to_string(),
                        variant: variant.map(|v| v.to_string()),
                    },
                    line: pos.0,
                    col: pos.1,
                    node,
                });
            }
        }
        Expr::Old(inner) => walk_expr(inner, receivers, pos, node, out),
        Expr::Ok(p) | Expr::Err(p) | Expr::Some(p) => {
            if let Some(p) = p {
                walk_expr(p, receivers, pos, node, out);
            }
        }
        Expr::None => {}
        Expr::Unary(_op, e) => walk_expr(e, receivers, pos, node, out),
        Expr::Binary(_op, l, r) => {
            walk_expr(l, receivers, pos, node, out);
            walk_expr(r, receivers, pos, node, out);
        }
        Expr::Call(callee, args) => {
            walk_expr(callee, receivers, pos, node, out);
            for a in args {
                walk_expr(a, receivers, pos, node, out);
            }
        }
        Expr::Field(base, _fname) => walk_expr(base, receivers, pos, node, out),
        Expr::MethodCall(base, name, args) => {
            if let Expr::Ident(r) = base.as_ref() {
                if let Some(on) = receivers.get(r) {
                    // A builtin method name is only suppressed when the receiver
                    // is a sealed builtin (i.e. `self` inside `impl Int/Float/
                    // String`). A same-named method on a user struct is a real
                    // reference and must be reported until its impl arrives.
                    let builtin_recv = BUILTIN_TYPES.contains(&on.as_str());
                    // `transition` is a compiler builtin on any state-gated
                    // struct (it is never a user method), so it never needs a
                    // definition to resolve.
                    let state_builtin = name == "transition";
                    if !((builtin_recv && BUILTIN_METHODS.contains(&name.as_str()))
                        || state_builtin)
                    {
                        out.push(RefSite {
                            reference: SymRef::Method { on: on.clone(), name: name.clone() },
                            line: pos.0,
                            col: pos.1,
                            node,
                        });
                    }
                }
            }
            for a in args {
                walk_expr(a, receivers, pos, node, out);
            }
        }
        Expr::StructInit(name, fields) => {
            out.push(RefSite {
                reference: SymRef::Type(generic_base(name).to_string()),
                line: pos.0,
                col: pos.1,
                node,
            });
            for (_fname, e) in fields {
                walk_expr(e, receivers, pos, node, out);
            }
        }
        Expr::List(items) => {
            for it in items {
                walk_expr(it, receivers, pos, node, out);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                walk_expr(k, receivers, pos, node, out);
                walk_expr(v, receivers, pos, node, out);
            }
        }
        Expr::Index(base, idx) => {
            walk_expr(base, receivers, pos, node, out);
            walk_expr(idx, receivers, pos, node, out);
        }
        Expr::Range(lo, hi) => {
            walk_expr(lo, receivers, pos, node, out);
            walk_expr(hi, receivers, pos, node, out);
        }
        Expr::Try(e) => walk_expr(e, receivers, pos, node, out),
        Expr::Spawn(inner) => walk_expr(inner, receivers, pos, node, out),
        Expr::Lambda(lam) => {
            for p in &lam.params {
                if let Type::Named(n) = &p.ty {
                    if n != "Any" {
                        walk_type(&p.ty, pos, node, out);
                    }
                } else {
                    walk_type(&p.ty, pos, node, out);
                }
            }
            if let Some(rt) = &lam.ret_ty {
                walk_type(rt, pos, node, out);
            }
            match &lam.body {
                LambdaBody::Expr(e) => walk_expr(e, receivers, pos, node, out),
                LambdaBody::Block(stmts) => {
                    for s in stmts {
                        walk_stmt(s, receivers, pos, node, out);
                    }
                }
            }
        }
        Expr::TraitRef(inner, _) => {
            walk_expr(inner, receivers, pos, node, out);
        }
        Expr::Match(me) => {
            let pos = (me.line, me.col);
            let node = Some(me.id);
            walk_expr(&me.value, receivers, pos, node, out);
            for arm in &me.arms {
                for pat in arm.all_patterns() {
                    walk_expr(pat, receivers, pos, node, out);
                }
                if let Some(g) = &arm.guard {
                    walk_expr(g, receivers, pos, node, out);
                }
                walk_expr(&arm.body, receivers, pos, node, out);
            }
        }
        Expr::Block(b) => {
            for s in &b.stmts {
                walk_stmt(s, receivers, pos, node, out);
            }
        }
        Expr::If(i) => {
            walk_expr(&i.condition, receivers, pos, node, out);
            for branch in [&i.then_body, &i.else_body] {
                for s in branch {
                    walk_stmt(s, receivers, pos, node, out);
                }
            }
        }
        Expr::Region(r) => {
            for s in &r.body {
                walk_stmt(s, receivers, pos, node, out);
            }
        }
    }
}