#![allow(dead_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeId(pub u64);

impl NodeId {
    pub fn none() -> Self {
        NodeId(0)
    }
}

#[derive(Debug, Clone)]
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

#[derive(Debug, Clone)]
pub struct Program {
    pub items: Vec<Item>,
}

#[derive(Debug, Clone)]
pub enum Item {
    ModuleTag(ModuleTag),
    Struct(StructDef),
    Impl(ImplDef),
    State(StateDef),
    Import(Import),
}

#[derive(Debug, Clone)]
pub struct ModuleTag {
    pub name: String,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub module: String,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<Field>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
}

#[derive(Debug, Clone)]
pub struct StateDef {
    pub name: String,
    pub variants: Vec<String>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct ImplDef {
    pub target: String,
    pub state: Option<String>,
    pub methods: Vec<Method>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct Method {
    pub id: NodeId,
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: Option<Type>,
    pub body: Vec<Stmt>,
    pub requires: Option<Expr>,
    pub ensures: Option<Expr>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub is_mut: bool,
}

#[derive(Debug, Clone)]
pub enum Type {
    Named(String),
    Option(Box<Type>),
    Result(Box<Type>, Box<Type>),
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
}

#[derive(Debug, Clone)]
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
}

#[derive(Debug, Clone)]
pub struct LetStmt {
    pub id: NodeId,
    pub mutable: bool,
    pub name: String,
    pub ty: Option<Type>,
    pub value: Expr,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct AssignStmt {
    pub id: NodeId,
    pub target: Expr,
    pub value: Expr,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct EmitStmt {
    pub id: NodeId,
    pub event: Expr,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct OnStmt {
    pub id: NodeId,
    pub event: Expr,
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct LoopStmt {
    pub id: NodeId,
    pub item: Option<String>,
    pub iterable: Option<Expr>,
    pub body: Vec<Stmt>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct IfStmt {
    pub id: NodeId,
    pub condition: Expr,
    pub then_body: Vec<Stmt>,
    pub else_body: Option<Vec<Stmt>>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct MatchStmt {
    pub id: NodeId,
    pub value: Expr,
    pub arms: Vec<MatchArm>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Expr,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Ident(String),
    Old(Box<Expr>),
    Ok(Option<Box<Expr>>),
    Err(Option<Box<Expr>>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Field(Box<Expr>, String),
    MethodCall(Box<Expr>, String, Vec<Expr>),
    StructInit(String, Vec<(String, Expr)>),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Index(Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
}

#[derive(Debug, Clone)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone)]
pub enum TypeKind {
    Int,
    Float,
    Str,
    Bool,
}
