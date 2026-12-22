#![allow(dead_code)]

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeId(pub u64);

impl NodeId {
    pub fn none() -> Self {
        NodeId(0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeIdGen {
    next: u64,
}

impl NodeIdGen {
    pub fn new() -> Self {
        Self { next: 1 }
    }

    pub fn fresh(&mut self) -> NodeId {
        let id = NodeId(self.next);
        self.next += 1;
        id
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Item {
    ModuleTag(ModuleTag),
    Struct(StructDef),
    Impl(ImplDef),
    Trait(TraitDef),
    State(StateDef),
    Import(Import),
    Const(ConstDef),
    Global(GlobalDef),
    ExternFn(ExternFnDef),
    Enum(EnumDef),
    /// I8: `export fn name(params) -> Ret { body }` — a top-level function
    /// compiled to an exact-symbol external C function (callable from a host
    /// program that embeds the emitted Aegis library). Params and returns are
    /// restricted to C-marshalable scalars in v1.
    ExportFn(ExportFnDef),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConstDef {
    pub name: String,
    pub ty: Option<Type>,
    pub value: Expr,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlobalDef {
    pub name: String,
    pub mutable: bool,
    pub ty: Option<Type>,
    pub value: Option<Expr>,
    pub line: usize,
    pub col: usize,
}

/// L4c: External C function declaration for FFI
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternFnDef {
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: Option<Type>,
    pub line: usize,
    pub col: usize,
}

/// I8: a top-level exported function with an exact C symbol name. Bodies are
/// checked like methods (params in scope, `return` against `ret_ty`) but have
/// no `self`, no state gate, and no contracts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportFnDef {
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: Option<Type>,
    pub body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleTag {
    pub name: String,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Import {
    pub module: String,
    pub line: usize,
    pub col: usize,
}

/// L4b: Visibility modifier for items
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Visibility {
    Private,
    Public,
}

impl Default for Visibility {
    fn default() -> Self {
        Visibility::Private
    }
}

/// L4a: a type parameter with optional trait bounds.
/// e.g. `T: Ord` or `T: Ord + Hash` or just `T` (no bounds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TyParam {
    pub name: String,
    /// Trait bounds: `T: Ord + Hash` -> ["Ord", "Hash"]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bounds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructDef {
    pub name: String,
    /// L4: type parameters for generic structs, e.g. `struct Stack[T]`.
    /// Empty for non-generic structs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ty_params: Vec<TyParam>,
    pub fields: Vec<Field>,
    pub line: usize,
    pub col: usize,
    /// L4b: visibility modifier
    #[serde(default, skip_serializing_if = "is_private")]
    pub visibility: Visibility,
    /// L5b: actor marker. An actor is a struct that can be spawned (`spawn
    /// Name { ... }`) into an independent instance; `on` handlers inside its
    /// impl capture the targeted instance as `self`. Always plain structs
    /// unless written with `actor` instead of `struct`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_actor: bool,
    /// I6: declared with `extern struct` — a C-layout struct with explicit
    /// field layout, passed by value (or by pointer via `out name`) across the
    /// extern boundary. Field types are restricted to C scalars, handles, and
    /// nested extern structs (checked in semantic).
    #[serde(default, skip_serializing_if = "is_false")]
    pub repr_c: bool,
    /// `@derive(Name, ...)` tags attached to this struct: trait
    /// implementations synthesized before semantic analysis.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derives: Vec<String>,
}

fn is_private(v: &Visibility) -> bool {
    matches!(v, Visibility::Private)
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    /// L4b: visibility modifier
    #[serde(default, skip_serializing_if = "is_private")]
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateDef {
    pub name: String,
    pub variants: Vec<String>,
    pub line: usize,
    pub col: usize,
}

/// L7: a user-defined sum type. `enum Shape { Circle(Float), Empty }` —
/// variant construction via `Shape::Circle(2.5)` / `Shape::Empty`, consumed by
/// an exhaustive `match`. Each variant carries zero or more payload fields;
/// unit variants carry none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<EnumVariant>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumVariant {
    pub name: String,
    pub fields: Vec<Type>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImplDef {
    pub target: String,
    /// The trait this impl provides, i.e. the `T` in `impl T for S`. Methods
    /// still register against the concrete `target` struct, so trait method
    /// calls resolve statically on the receiver's type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trait_name: Option<String>,
    pub state: Option<String>,
    pub methods: Vec<Method>,
    pub line: usize,
    pub col: usize,
}

/// L3e: a named set of method signatures — the behavioral spec a struct
/// agrees to honour through `impl Trait for Struct`. Traits carry no bodies (a
/// parsing error if one is given) and their `requires`/`ensures` clauses are
/// specification-only in v1: the implementing method must redeclare each one,
/// and it is the impl's own clause that is compiled and run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraitDef {
    pub name: String,
    /// L4a: type parameters for generic traits, e.g. `trait Sink[T]`.
    /// Implementations pin them with concrete args: `impl Sink[Int] for Stack`.
    /// Empty for non-generic traits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ty_params: Vec<TyParam>,
    pub methods: Vec<Method>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Method {
    pub id: NodeId,
    pub name: String,
    /// L4a: type parameters for generic methods, e.g. `fn first[T](self, xs: List[T])`.
    /// Empty for non-generic methods.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ty_params: Vec<TyParam>,
    pub params: Vec<Param>,
    pub ret_ty: Option<Type>,
    pub body: Vec<Stmt>,
    pub requires: Option<Expr>,
    pub ensures: Option<Expr>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub is_mut: bool,
    /// I3: `out name: T` marks an extern parameter the C callee writes
    /// through (`T*`). Only legal in `extern "C"` declarations.
    pub is_out: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Type {
    Named(String),
    Option(Box<Type>),
    Result(Box<Type>, Box<Type>),
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    /// `fn(A, B) -> R` — function type, written with the `fn` keyword in
    /// annotations. Values of this type are closures.
    Func(Vec<Type>, Box<Type>),
    /// `&TraitName` — trait reference type for dynamic dispatch.
    /// Holds a pointer to an object and its vtable.
    TraitRef(String),
    /// I2: `Handle[Tag]` - an opaque C pointer. The tag is a phantom name
    /// (never resolved, never declared); it exists so a `Handle[FILE]` and a
    /// `Handle[sqlite3]` cannot be mixed. One pointer wide at runtime and
    /// never dereferenceable from Aegis.
    Handle(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Stmt {
    Let(LetStmt),
    Assign(AssignStmt),
    Return(Option<Expr>, NodeId, usize, usize),
    Emit(EmitStmt),
    On(OnStmt),
    Loop(LoopStmt),
    If(IfStmt),
    Match(MatchStmt),
    Expr(Expr, NodeId, usize, usize),
    Break,
    Continue,
    Transition(Expr),
    Region(RegionStmt),
}

/// `region { ... }`: statements run with a thread-local allocation arena
/// active; the arena is released when the block exits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegionStmt {
    pub id: NodeId,
    pub body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LetStmt {
    pub id: NodeId,
    pub mutable: bool,
    pub name: String,
    pub ty: Option<Type>,
    pub value: Expr,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssignStmt {
    pub id: NodeId,
    pub target: Expr,
    pub value: Expr,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmitStmt {
    pub id: NodeId,
    pub event: Expr,
    /// L5: optional delay in milliseconds for scheduled events
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<Expr>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnStmt {
    pub id: NodeId,
    pub event: Expr,
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopStmt {
    pub id: NodeId,
    pub item: Option<String>,
    /// L8: `loop (k, v) in map { ... }` binds a map's key and value per entry.
    pub pair: Option<(String, String)>,
    pub iterable: Option<Expr>,
    pub body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IfStmt {
    pub id: NodeId,
    pub condition: Expr,
    pub then_body: Vec<Stmt>,
    pub else_body: Option<Vec<Stmt>>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchStmt {
    pub id: NodeId,
    pub value: Expr,
    pub arms: Vec<MatchArm>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchArm {
    pub pattern: Expr,
    /// `A | B => ...` — extra patterns sharing this arm's body. Empty for a
    /// single-pattern arm; `#[serde(default)]` keeps it wire-compatible.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub or_patterns: Vec<Expr>,
    /// L7: `pat if <expr> => ...` — a boolean guard evaluated only after the
    /// pattern matches; the arm body runs only when both hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Expr>,
    pub body: Vec<Stmt>,
}

impl MatchArm {
    /// All patterns this arm matches, primary first.
    pub fn all_patterns(&self) -> impl Iterator<Item = &Expr> {
        std::iter::once(&self.pattern).chain(self.or_patterns.iter())
    }
}

/// `match value { pattern => expr, ... }` in expression position. Arm bodies
/// are single expressions, or `Expr::Block` for a `=> { ... }` value block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchExpr {
    pub id: NodeId,
    pub value: Expr,
    pub arms: Vec<MatchExprArm>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchExprArm {
    pub pattern: Expr,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub or_patterns: Vec<Expr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Expr>,
    /// Single expression, or `Expr::Block` for a `=> { ... }` arm.
    pub body: Expr,
}

/// A statement block in value position: the value is the tail expression
/// (the last statement when it is an `Expr`), else `Empty`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockExpr {
    pub id: NodeId,
    pub stmts: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

/// `if cond { ... } else { ... }` in value position. Both branches are
/// required and must yield one type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IfExpr {
    pub id: NodeId,
    pub condition: Expr,
    pub then_body: Vec<Stmt>,
    pub else_body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

/// `region { ... }` in value position: the arena pops at the boundary and a
/// tainted value is promoted out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegionExpr {
    pub id: NodeId,
    pub body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

impl MatchExprArm {
    /// All patterns this arm matches, primary first.
    pub fn all_patterns(&self) -> impl Iterator<Item = &Expr> {
        std::iter::once(&self.pattern).chain(self.or_patterns.iter())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum InterpPart {
    /// Literal text between interpolations.
    Lit(String),
    /// A `{expr}` interpolation hole, optionally with a format specifier
    /// (`{expr:.3f}`, `{expr:>8}`, `{expr:05d}`).
    Expr(Expr, Option<FormatSpec>),
}

/// L6: a format specifier on an interpolation hole. Grammar:
/// `[[fill]align][width][.precision][type]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormatSpec {
    /// Fill character; `None` means a space (or `0` for zero-padded width).
    pub fill: Option<char>,
    /// Horizontal alignment. `None` = type default (left for Str, right else).
    pub align: Option<Align>,
    /// Minimum field width (characters).
    pub width: Option<i64>,
    /// Decimal places (Float `f`/`e`) or max width (Str).
    pub precision: Option<i64>,
    /// Conversion type.
    pub ty: SpecType,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Align {
    Left,
    Right,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SpecType {
    /// Float fixed-point (`f`): fixed decimal places.
    F,
    /// Int decimal (`d`).
    D,
    /// String (`s`).
    S,
    /// General (`g`): shortest of `%e`/`%f` — the `str(Float)` default.
    G,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    Int(i64),
    Float(f64),
    Str(String),
    /// L-track: `"a {x} b"` — literal/interpolation parts, lowered to
    /// `aegis_str_cat` with `str(...)` conversions. Round-trips through the
    /// S3 wire schema and the formatter.
    Interp(Vec<InterpPart>),
    Bool(bool),
    Ident(String),
    Old(Box<Expr>),
    Ok(Option<Box<Expr>>),
    Err(Option<Box<Expr>>),
    /// `Option[T]` present-value constructor/pattern: `some(v)` / bare `some`.
    /// Mirrors `Ok`/`Err` — payload `None` means `Option[Empty]`.
    Some(Option<Box<Expr>>),
    /// `Option[T]` absent-value constructor/pattern: `none`.
    None,
    /// I2: `null` - the null opaque pointer. Only valid where a handle is
    /// expected (an annotation, an argument, or a handle comparison).
    Null,
    /// I3: `out name` in an extern call. The callee writes a fresh local
    /// through a slot the compiler allocates; `name` is bound (in scope)
    /// for statements following the one containing the call.
    Out(String),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Field(Box<Expr>, String),
    MethodCall(Box<Expr>, String, Vec<Expr>),
    StructInit(String, Vec<(String, Expr)>),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Index(Box<Expr>, Box<Expr>),
    /// `expr?` — propagate a Result/Option error/absence to the enclosing method.
    Try(Box<Expr>),
    /// Integer range `lo..hi` — exclusive upper bound, valid only as a
    /// `loop i in lo..hi` iterable (mirrors Rust's `Range`).
    Range(Box<Expr>, Box<Expr>),
    /// L5b: `spawn Counter { ... }` — create an independent actor instance and
    /// evaluate to its actor handle (an Int routing id). The inner expression
    /// is the struct initializer for the actor type.
    Spawn(Box<Expr>),
    /// `|x, y| body` — anonymous closure. Evaluates to an owned closure value
    /// that can be called with `f(args)` or passed to `map`/`filter`/`fold`/
    /// `sort`. Captures enclosing scalar locals by value.
    Lambda(Box<LambdaDef>),
    /// `match value { pattern => expr, ... }` in expression position.
    Match(Box<MatchExpr>),
    /// `{ ... }` in value position - only produced by the if/match/region
    /// head parsers (there is no bare block primary).
    Block(Box<BlockExpr>),
    /// `if c { a } else { b }` in value position.
    If(Box<IfExpr>),
    /// `region { ... }` in value position: the arena pops at the boundary.
    Region(Box<RegionExpr>),
    /// L3: `&expr as &TraitName` — create a trait reference for dynamic dispatch.
    /// The String is the trait name, the Expr is the value being referenced.
    TraitRef(Box<Expr>, String),
}

impl Expr {
    /// Identity of this node within one Program instance (the AST is not
    /// cloned between analysis and codegen). NodeId alone is not unique:
    /// every source file is parsed with its own generator. Side tables that
    /// must survive from the analyzer to codegen key on this.
    pub fn addr(&self) -> usize {
        self as *const Expr as usize
    }
}

/// Value of a statement block in expression position: its tail expression
/// (the last statement, when it is an `Expr`), else nothing (`Empty`).
pub fn block_tail(stmts: &[Stmt]) -> Option<&Expr> {
    match stmts.last() {
        Some(Stmt::Expr(e, ..)) => Some(e),
        _ => None,
    }
}

impl LambdaDef {
    /// Free variables used in the body that are not bound by the lambda's own
    /// params or local binders — these become the closure's captured slots.
    pub fn free_vars(&self) -> Vec<String> {
        lambda_free_vars(&self.params, &self.body)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LambdaDef {
    pub id: NodeId,
    pub params: Vec<Param>,
    pub ret_ty: Option<Type>,
    pub body: LambdaBody,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LambdaBody {
    /// Single-expression body: `|x| x * 2`.
    Expr(Box<Expr>),
    /// Statement block body: `|x| -> Int { return x * 2 }`. `return` inside
    /// returns from the closure itself.
    Block(Vec<Stmt>),
}

/// L3: free variables of a lambda — idents referenced in the body that are not
/// bound by the lambda's own params or local binders. These become the
/// closure's captured slots, sorted for a deterministic slot order.
///
/// The binder pass runs first over the whole body so the reference pass can
/// ignore locals; nested lambdas contribute their params to the bound set so
/// they are never treated as free in the outer closure (nested lambdas are
/// rejected by the checker in v1 anyway).
pub fn lambda_free_vars(params: &[Param], body: &LambdaBody) -> Vec<String> {
    fn bind_pattern(e: &Expr, bound: &mut std::collections::HashSet<String>) {
        match e {
            Expr::Ident(n) => {
                if n != "_" {
                    if let Some(c) = n.chars().next() {
                        if c.is_lowercase() {
                            bound.insert(n.clone());
                        }
                    }
                }
            }
            Expr::Call(_, args) => {
                for a in args {
                    bind_pattern(a, bound);
                }
            }
            Expr::Field(_, _) => {}
            Expr::Index(b, i) => {
                bind_pattern(b, bound);
                bind_pattern(i, bound);
            }
            Expr::List(items) => {
                for it in items {
                    bind_pattern(it, bound);
                }
            }
            Expr::Some(e) | Expr::Ok(e) | Expr::Err(e) => {
                if let Some(inner) = e {
                    bind_pattern(inner, bound);
                }
            }
            // Arm bindings are added flat, like the statement form: an
            // over-approximation that never drops a real capture.
            Expr::Match(me) => {
                for arm in &me.arms {
                    bind_pattern(&arm.pattern, bound);
                    for p in &arm.or_patterns {
                        bind_pattern(p, bound);
                    }
                }
            }
            _ => {}
        }
    }
    fn bind_stmts(stmts: &[Stmt], bound: &mut std::collections::HashSet<String>) {
        for s in stmts {
            match s {
                Stmt::Let(l) => {
                    bound.insert(l.name.clone());
                }
                Stmt::Match(m) => {
                    for arm in &m.arms {
                        bind_pattern(&arm.pattern, bound);
                        for p in &arm.or_patterns {
                            bind_pattern(p, bound);
                        }
                        bind_stmts(&arm.body, bound);
                    }
                }
                Stmt::Assign(_) | Stmt::Return(..) | Stmt::Emit(_) => {}
                Stmt::On(o) => {
                    for p in &o.params {
                        bound.insert(p.name.clone());
                    }
                    bind_stmts(&o.body, bound);
                }
                Stmt::Loop(l) => {
                    if let Some(item) = &l.item {
                        bound.insert(item.clone());
                    }
                    if let Some((k, v)) = &l.pair {
                        bound.insert(k.clone());
                        bound.insert(v.clone());
                    }
                    bind_stmts(&l.body, bound);
                }
                Stmt::If(f) => {
                    bind_stmts(&f.then_body, bound);
                    if let Some(eb) = &f.else_body {
                        bind_stmts(eb, bound);
                    }
                }

                Stmt::Expr(..) | Stmt::Transition(_) | Stmt::Break | Stmt::Continue => {}
                Stmt::Region(r) => bind_stmts(&r.body, bound),
            }
        }
    }
    fn ref_expr(
        e: &Expr,
        referenced: &mut std::collections::HashSet<String>,
        bound: &std::collections::HashSet<String>,
    ) {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::None
            | Expr::Null
            | Expr::Out(_) => {}
            Expr::Interp(parts) => {
                for part in parts {
                    if let InterpPart::Expr(hole, _) = part {
                        ref_expr(hole, referenced, bound);
                    }
                }
            }
            Expr::Ident(name) => {
                if !bound.contains(name) {
                    referenced.insert(name.clone());
                }
            }
            Expr::Old(inner) | Expr::Try(inner) | Expr::Unary(_, inner) => {
                ref_expr(inner, referenced, bound);
            }
            Expr::Ok(p) | Expr::Err(p) | Expr::Some(p) => {
                if let Some(p) = p {
                    ref_expr(p, referenced, bound);
                }
            }
            Expr::Binary(_, l, r) => {
                ref_expr(l, referenced, bound);
                ref_expr(r, referenced, bound);
            }
            Expr::Call(callee, args) | Expr::MethodCall(callee, _, args) => {
                ref_expr(callee, referenced, bound);
                for a in args {
                    ref_expr(a, referenced, bound);
                }
            }
            Expr::Field(base, _) | Expr::Index(base, _) => {
                ref_expr(base, referenced, bound);
            }
            Expr::StructInit(_, fields) => {
                for (_f, v) in fields {
                    ref_expr(v, referenced, bound);
                }
            }
            Expr::List(items) => {
                for it in items {
                    ref_expr(it, referenced, bound);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    ref_expr(k, referenced, bound);
                    ref_expr(v, referenced, bound);
                }
            }
            Expr::Range(lo, hi) => {
                ref_expr(lo, referenced, bound);
                ref_expr(hi, referenced, bound);
            }
            Expr::Spawn(inner) => {
                ref_expr(inner, referenced, bound);
            }
            Expr::Lambda(lam) => {
                // L8: nested closures. The inner lambda's params bind within
                // its own body (so they never leak to the outer closure), but
                // refs it uses that neither binder set covers become transitive
                // captures of the outer closure (the inner reads them out of
                // the outer's scope at codegen time).
                let mut inner_bound = bound.clone();
                for p in &lam.params {
                    inner_bound.insert(p.name.clone());
                }
                match &lam.body {
                    LambdaBody::Expr(be) => ref_expr(be, referenced, &inner_bound),
                    LambdaBody::Block(stmts) => {
                        bind_stmts(stmts, &mut inner_bound);
                        ref_stmts(stmts, referenced, &inner_bound);
                    }
                }
            }
            Expr::TraitRef(inner, _) => {
                ref_expr(inner, referenced, bound);
            }
            Expr::Match(me) => {
                ref_expr(&me.value, referenced, bound);
                for arm in &me.arms {
                    if let Some(g) = &arm.guard {
                        ref_expr(g, referenced, bound);
                    }
                    ref_expr(&arm.body, referenced, bound);
                }
            }
            Expr::Block(b) => {
                let mut inner = bound.clone();
                bind_stmts(&b.stmts, &mut inner);
                ref_stmts(&b.stmts, referenced, &inner);
            }
            Expr::If(i) => {
                ref_expr(&i.condition, referenced, bound);
                for branch in [&i.then_body, &i.else_body] {
                    let mut inner = bound.clone();
                    bind_stmts(branch, &mut inner);
                    ref_stmts(branch, referenced, &inner);
                }
            }
            Expr::Region(r) => {
                let mut inner = bound.clone();
                bind_stmts(&r.body, &mut inner);
                ref_stmts(&r.body, referenced, &inner);
            }
        }
    }
    fn ref_stmts(
        stmts: &[Stmt],
        referenced: &mut std::collections::HashSet<String>,
        bound: &std::collections::HashSet<String>,
    ) {
        for s in stmts {
            match s {
                Stmt::Let(l) => ref_expr(&l.value, referenced, bound),
                Stmt::Assign(a) => ref_expr(&a.value, referenced, bound),
                Stmt::Return(e, ..) => {
                    if let Some(e) = e {
                        ref_expr(e, referenced, bound);
                    }
                }
                Stmt::Emit(e) => ref_expr(&e.event, referenced, bound),
                Stmt::On(o) => ref_stmts(&o.body, referenced, bound),
                Stmt::Loop(l) => {
                    if let Some(it) = &l.iterable {
                        ref_expr(it, referenced, bound);
                    }
                    if let Some(item) = &l.item {
                        if !bound.contains(item) {
                            referenced.insert(item.clone());
                        }
                    }
                    if let Some((k, v)) = &l.pair {
                        if !bound.contains(k) {
                            referenced.insert(k.clone());
                        }
                        if !bound.contains(v) {
                            referenced.insert(v.clone());
                        }
                    }
                    ref_stmts(&l.body, referenced, bound);
                }
                Stmt::If(f) => {
                    ref_expr(&f.condition, referenced, bound);
                    ref_stmts(&f.then_body, referenced, bound);
                    if let Some(eb) = &f.else_body {
                        ref_stmts(eb, referenced, bound);
                    }
                }
                Stmt::Match(ms) => {
                    ref_expr(&ms.value, referenced, bound);
                    for arm in &ms.arms {
                        ref_stmts(&arm.body, referenced, bound);
                    }
                }
                Stmt::Expr(e, ..) | Stmt::Transition(e) => {
                    ref_expr(e, referenced, bound);
                }
                Stmt::Break | Stmt::Continue => {}
                Stmt::Region(r) => ref_stmts(&r.body, referenced, bound),
            }
        }
    }

    let mut bound: std::collections::HashSet<String> =
        params.iter().map(|p| p.name.clone()).collect();
    let mut referenced = std::collections::HashSet::new();
    match body {
        LambdaBody::Expr(e) => {
            ref_expr(e, &mut referenced, &bound);
        }
        LambdaBody::Block(stmts) => {
            bind_stmts(stmts, &mut bound);
            ref_stmts(stmts, &mut referenced, &bound);
        }
    }
    let mut v: Vec<String> = referenced.into_iter().collect();
    v.sort();
    v
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Shl,
    Shr,
    Band,
    Bxor,
    Bor,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum UnaryOp {
    Neg,
    Not,
    Bnot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypeKind {
    Int,
    Float,
    Str,
    Bool,
}
