use crate::ast::*;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Diag {
    pub category: &'static str,
    pub message: String,
    pub line: usize,
    pub col: usize,
}

impl Diag {
    fn new(category: &'static str, message: impl Into<String>, line: usize, col: usize) -> Self {
        Self { category, message: message.into(), line, col }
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
}

impl RType {
    fn from_ast(ty: &Type, self_ty: &RType) -> RType {
        match ty {
            Type::Named(n) if n == "Self" => self_ty.clone(),
            Type::Named(n) => match n.as_str() {
                "Int" => RType::Int,
                "Float" => RType::Float,
                "Bool" => RType::Bool,
                "String" => RType::Str,
                "Empty" => RType::Empty,
                "Error" => RType::Error,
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
        }
    }
}

#[derive(Debug, Clone)]
pub struct StructInfo {
    pub module: Option<String>,
    pub fields: Vec<FieldInfo>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub name: String,
    pub ty: RType,
    pub mutable: bool,
}

#[derive(Debug, Clone)]
pub struct StateInfo {
    pub variants: Vec<String>,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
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
pub struct ParamInfo {
    pub name: String,
    pub ty: RType,
    pub is_mut: bool,
}

pub struct Analyzer {
    pub diagnostics: Vec<Diag>,
    pub checks: usize,
    structs: HashMap<String, StructInfo>,
    states: HashMap<String, StateInfo>,
    methods: HashMap<String, Vec<MethodInfo>>,
    impl_gates: HashMap<String, Option<String>>,
    modules: Vec<String>,
    imports: Vec<String>,
}

#[derive(Debug, Clone)]
struct Var {
    ty: RType,
    mutable: bool,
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

impl Analyzer {
    pub fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
            checks: 0,
            structs: HashMap::new(),
            states: HashMap::new(),
            methods: HashMap::new(),
            impl_gates: HashMap::new(),
            modules: Vec::new(),
            imports: Vec::new(),
        }
    }

    pub fn check_program(&mut self, program: &Program) {
        self.collect(program);
        self.check_imports();
        self.check_bodies(program);
        self.checks = program.items.len() + self.methods.values().map(|v| v.len()).sum::<usize>();
    }

    fn collect(&mut self, program: &Program) {
        for item in &program.items {
            match item {
                Item::ModuleTag(m) => {
                    self.modules.push(m.name.clone());
                }
                Item::Import(i) => self.imports.push(i.module.clone()),
                Item::Struct(s) => self.collect_struct(s),
                Item::State(s) => self.collect_state(s),
                Item::Impl(im) => self.collect_impl(im),
            }
        }
    }

    fn collect_struct(&mut self, s: &StructDef) {
        let fields: Vec<FieldInfo> = s
            .fields
            .iter()
            .map(|f| FieldInfo {
                name: f.name.clone(),
                ty: RType::from_ast(&f.ty, &RType::Named(s.name.clone())),
                mutable: f.mutable,
            })
            .collect();
        self.structs.insert(
            s.name.clone(),
            StructInfo { module: None, fields, line: s.line, col: s.col },
        );
    }

    fn collect_state(&mut self, s: &StateDef) {
        self.states.insert(
            s.name.clone(),
            StateInfo { variants: s.variants.clone(), line: s.line, col: s.col },
        );
    }

    fn collect_impl(&mut self, im: &ImplDef) {
        let name = im.target.clone();
        if !self.structs.contains_key(&name) {
            self.diagnostics.push(Diag::new(
                "module",
                format!("impl target '{}' is not a declared struct", name),
                im.line,
                im.col,
            ));
        }
        self.impl_gates.insert(name.clone(), im.state.clone());
        let target_ty = RType::Named(name.clone());
        let methods: Vec<MethodInfo> = im
            .methods
            .iter()
            .map(|m| {
                let params: Vec<ParamInfo> = m
                    .params
                    .iter()
                    .map(|p| ParamInfo {
                        name: p.name.clone(),
                        ty: RType::from_ast(&p.ty, &target_ty),
                        is_mut: p.is_mut,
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
        self.methods.entry(name).or_default().extend(methods);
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
        for item in &program.items {
            if let Item::Impl(im) = item {
                let target_ty = RType::Named(im.target.clone());
                for m in &im.methods {
                    self.check_method(m, &target_ty, &im.state);
                }
            }
        }
    }

    fn err(&mut self, category: &'static str, msg: impl Into<String>, line: usize, col: usize) {
        self.diagnostics.push(Diag::new(category, msg, line, col));
    }

    fn check_method(&mut self, m: &Method, target: &RType, gated_state: &Option<String>) {
        let mut scope = Scope::new(None);
        for p in &m.params {
            scope.push(p.name.clone(), RType::from_ast(&p.ty, target), p.is_mut);
        }
        let ret_ty = m.ret_ty.as_ref().map(|t| RType::from_ast(t, target));

        if let Some(req) = &m.requires {
            self.check_expr(req, &mut scope, ret_ty.as_ref(), target, gated_state);
        }
        if let Some(ens) = &m.ensures {
            self.check_expr(ens, &mut scope, ret_ty.as_ref(), target, gated_state);
        }
        for stmt in &m.body {
            self.check_stmt(stmt, &mut scope, ret_ty.as_ref(), target, gated_state);
        }
    }

    fn check_stmt(
        &mut self,
        stmt: &Stmt,
        scope: &mut Scope,
        ret_ty: Option<&RType>,
        target: &RType,
        gated: &Option<String>,
    ) {
        match stmt {
            Stmt::Let(l) => {
                let value_ty = self.check_expr(&l.value, scope, ret_ty, target, gated);
                let decl_ty =
                    l.ty.as_ref().map(|t| RType::from_ast(t, target));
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
            Stmt::Return(e) => match (ret_ty, e) {
                (None, Some(_)) => self.err(
                    "type",
                    "return with a value in a method with no return type",
                    0,
                    0,
                ),
                (Some(ret), Some(expr)) => {
                    let ok_err = matches!(expr, Expr::Ok(_) | Expr::Err(_));
                    let t = self.check_expr(expr, scope, ret_ty, target, gated);
                    if let Some(t) = t {
                        let compatible = if ok_err {
                            matches!(
                                (ret, expr),
                                (RType::Result(_, _), Expr::Ok(_)) | (RType::Result(_, _), Expr::Err(_))
                            )
                        } else {
                            types_compatible(ret, &t)
                        };
                        if !compatible {
                            self.err(
                                "type",
                                format!("return type mismatch: expected {:?}, got {:?}", ret, t),
                                0,
                                0,
                            );
                        }
                    }
                }
                _ => {}
            },
            Stmt::Emit(e) => {
                self.check_emit(&e.event);
            }
            Stmt::On(o) => {
                let mut inner = Scope::new(Some(Box::new(scope.clone())));
                for p in &o.params {
                    inner.push(
                        p.name.clone(),
                        RType::from_ast(&p.ty, target),
                        p.is_mut,
                    );
                }
                for s in &o.body {
                    self.check_stmt(s, &mut inner, ret_ty, target, gated);
                }
            }
            Stmt::Loop(l) => match &l.item {
                Some(item) => {
                    let mut inner = Scope::new(Some(Box::new(scope.clone())));
                    let elem = l
                        .iterable
                        .as_ref()
                        .map(|e| self.check_expr(e, scope, ret_ty, target, gated))
                        .flatten()
                        .unwrap_or(RType::Any);
                    let elem_ty = match elem {
                        RType::List(inner) => *inner,
                        _ => RType::Any,
                    };
                    inner.push(item.clone(), elem_ty, false);
                    for s in &l.body {
                        self.check_stmt(s, &mut inner, ret_ty, target, gated);
                    }
                }
                None => {
                    for s in &l.body {
                        self.check_stmt(s, scope, ret_ty, target, gated);
                    }
                }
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
                for s in &f.then_body {
                    self.check_stmt(s, scope, ret_ty, target, gated);
                }
                if let Some(e) = &f.else_body {
                    for s in e {
                        self.check_stmt(s, scope, ret_ty, target, gated);
                    }
                }
            }
            Stmt::Match(ms) => {
                self.check_expr(&ms.value, scope, ret_ty, target, gated);
                for arm in &ms.arms {
                    let mut inner = Scope::new(Some(Box::new(scope.clone())));
                    match &arm.pattern {
                        Expr::Ident(name) => {
                            inner.push(name.clone(), RType::Any, false);
                        }
                        Expr::Ok(Some(p)) | Expr::Err(Some(p)) => {
                            if let Expr::Ident(name) = p.as_ref() {
                                inner.push(name.clone(), RType::Any, false);
                            } else {
                                self.check_expr(&arm.pattern, &mut inner, ret_ty, target, gated);
                            }
                        }
                        _ => {
                            self.check_expr(&arm.pattern, &mut inner, ret_ty, target, gated);
                        }
                    }
                    for s in &arm.body {
                        self.check_stmt(s, &mut inner, ret_ty, target, gated);
                    }
                }
            }
            Stmt::Expr(e) => {
                let t = self.check_expr(e, scope, ret_ty, target, gated);
                if let Some(RType::Result(..)) = t {
                    self.err(
                        "result",
                        "unhandled Result value (must be matched, returned, or bound)",
                        0,
                        0,
                    );
                }
            }
            Stmt::Break | Stmt::Continue | Stmt::Transition(_) => {}
        }
    }

    fn check_lvalue(&mut self, expr: &Expr, scope: &Scope) -> Option<RType> {
        match expr {
            Expr::Ident(name) => match scope.lookup(name) {
                Some(v) => {
                    if !v.mutable {
                        self.err(
                            "mutability",
                            format!("cannot assign to immutable '{}'", name),
                            0,
                            0,
                        );
                    }
                    Some(v.ty.clone())
                }
                None => {
                    self.err("name", format!("undefined variable '{}'", name), 0, 0);
                    None
                }
            },
            Expr::Field(base, fname) => {
                let base_ty = self.check_expr_inner(base, scope)?;
                match resolve_field(self, &base_ty, fname) {
                    Some(ft) => Some(ft),
                    None => {
                        self.err(
                            "name",
                            format!("no field '{}' on type {:?}", fname, base_ty),
                            0,
                            0,
                        );
                        None
                    }
                }
            }
            Expr::Index(_, _) => Some(RType::Any),
            _ => {
                self.err("mutability", "invalid assignment target", 0, 0);
                None
            }
        }
    }

    fn check_field_mut(&mut self, base: &Expr, fname: &str) {
        // field mutation requires a `mut` field AND a `mut self` receiver when accessed through self
        if let Expr::Ident(s) = base {
            if s == "self" {
                // mutability of self handled at param declaration; field-level mut recorded at collect
                let _ = fname;
            }
        }
    }

    fn check_emit(&mut self, event: &Expr) {
        match event {
            Expr::Call(_, _) | Expr::MethodCall(_, _, _) => {}
            _ => self.err("event", "emit requires an event expression", 0, 0),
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
        let _ = (ret_ty, target, gated);
        self.check_expr_inner(expr, scope)
    }

    // inner checker that only needs scope; used by check_expr and lvalue paths
    fn check_expr_inner(&mut self, expr: &Expr, scope: &Scope) -> Option<RType> {
        Some(match expr {
            Expr::Int(_) => RType::Int,
            Expr::Float(_) => RType::Float,
            Expr::Str(_) => RType::Str,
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
            Expr::Unary(op, e) => {
                let t = self.check_expr_inner(e, scope)?;
                match (op, &t) {
                    (UnaryOp::Neg, RType::Int) => RType::Int,
                    (UnaryOp::Neg, RType::Float) => RType::Float,
                    (UnaryOp::Not, RType::Bool) => RType::Bool,
                    (UnaryOp::Neg, RType::Any) | (UnaryOp::Not, RType::Any) => t,
                    _ => {
                        self.err("type", format!("unary {:?} on {:?} not allowed", op, t), 0, 0);
                        RType::Any
                    }
                }
            }
            Expr::Binary(op, l, r) => {
                let lt = self.check_expr_inner(l, scope)?;
                let rt = self.check_expr_inner(r, scope)?;
                self.check_binary(op, &lt, &rt)
            }
            Expr::Call(callee, args) => {
                for a in args {
                    self.check_expr_inner(a, scope);
                }
                if let Expr::Ident(name) = callee.as_ref() {
                    if scope.lookup(name).is_none() {
                        self.err("name", format!("unknown function '{}'", name), 0, 0);
                    }
                }
                RType::Any
            }
            Expr::Field(base, fname) => {
                let base_ty = self.check_expr_inner(base, scope)?;
                match resolve_field(self, &base_ty, fname) {
                    Some(t) => t,
                    None => {
                        if base_ty != RType::Any {
                            self.err(
                                "name",
                                format!("no field '{}' on type {:?}", fname, base_ty),
                                0,
                                0,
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
            Expr::List(items) => {
                let mut elem = RType::Any;
                for it in items {
                    let t = self.check_expr_inner(it, scope).unwrap_or(RType::Any);
                    if elem == RType::Any {
                        elem = t;
                    } else if !types_compatible(&elem, &t) {
                        self.err(
                            "type",
                            format!("heterogeneous list: {:?} vs {:?}", elem, t),
                            0,
                            0,
                        );
                    }
                }
                RType::List(Box::new(elem))
            }
            Expr::Map(_) => RType::Any,
            Expr::Index(base, idx) => {
                let bt = self.check_expr_inner(base, scope)?;
                self.check_expr_inner(idx, scope);
                match bt {
                    RType::List(inner) => *inner,
                    RType::Option(inner) => *inner,
                    _ => RType::Any,
                }
            }
        })
    }

    fn check_method_call(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Expr],
        scope: &Scope,
        _default_ret: RType,
    ) -> RType {
        for a in args {
            self.check_expr_inner(a, scope);
        }
        let base_ty = self.check_expr_inner(base, scope).unwrap_or(RType::Any);

        if name == "transition" {
            self.check_transition(args);
            return RType::Empty;
        }

        let method_ret = if let RType::Named(sn) = &base_ty {
            self.methods
                .get(sn)
                .and_then(|methods| methods.iter().find(|m| m.name == name))
                .map(|m| m.ret_ty.clone().unwrap_or(RType::Empty))
        } else {
            None
        };
        match method_ret {
            Some(t) => t,
            None => {
                if base_ty != RType::Any {
                    self.err(
                        "name",
                        format!("no method '{}' on type {:?}", name, base_ty),
                        0,
                        0,
                    );
                }
                RType::Any
            }
        }
    }

    fn check_transition(&mut self, args: &[Expr]) {
        let some_variant = args.first().and_then(|a| match a {
            Expr::Ident(path) => Some(path.clone()),
            _ => None,
        });
        let Some(path) = some_variant else {
            self.err("state", "transition requires a State::Variant argument", 0, 0);
            return;
        };
        let empty_scope = Scope::new(None);
        self.resolve_ident(&path, &empty_scope);
    }

    fn check_struct_init(&mut self, name: &str, fields: &[(String, Expr)]) -> RType {
        let Some(info) = self.structs.get(name) else {
            self.err("name", format!("unknown struct '{}'", name), 0, 0);
            return RType::Any;
        };
        let unknown: Vec<&str> = fields
            .iter()
            .filter(|(fname, _)| !info.fields.iter().any(|f| f.name == *fname))
            .map(|(fname, _)| fname.as_str())
            .collect();
        for fname in unknown {
            self.err(
                "name",
                format!("struct '{}' has no field '{}'", name, fname),
                0,
                0,
            );
        }
        RType::Named(name.to_string())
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
                        self.err(
                            "state",
                            format!("state '{}' has no variant '{}'", state, variant),
                            0,
                            0,
                        );
                        return RType::Any;
                    }
                    self.err("state", format!("unknown state '{}'", state), 0, 0);
                    RType::Any
                } else {
                    self.err("name", format!("undefined variable '{}'", name), 0, 0);
                    RType::Any
                }
            }
        }
    }

    fn check_binary(&mut self, op: &BinaryOp, lt: &RType, rt: &RType) -> RType {
        use BinaryOp::*;
        let numeric = matches!(op, Add | Sub | Mul | Div | Mod);
        let comparison = matches!(op, Eq | Ne | Lt | Lte | Gt | Gte);
        let logical = matches!(op, And | Or);

        if logical {
            if *lt == RType::Bool && *rt == RType::Bool {
                return RType::Bool;
            }
            self.err(
                "type",
                format!("logical op {:?} needs Bool operands, got {:?} and {:?}", op, lt, rt),
                0,
                0,
            );
            return RType::Any;
        }
        if numeric {
            if (lt == &RType::Int && rt == &RType::Int)
                || (lt == &RType::Float && rt == &RType::Float)
            {
                return lt.clone();
            }
            self.err(
                "type",
                format!(
                    "arithmetic op {:?} needs matching numeric operands, got {:?} and {:?}",
                    op, lt, rt
                ),
                0,
                0,
            );
            return RType::Any;
        }
        if comparison {
            if lt == rt || *lt == RType::Any || *rt == RType::Any {
                return RType::Bool;
            }
            self.err("type", format!("cannot compare {:?} with {:?}", lt, rt), 0, 0);
            return RType::Any;
        }
        RType::Any
    }
}

fn types_compatible(declared: &RType, actual: &RType) -> bool {
    if declared == actual {
        return true;
    }
    declared == &RType::Any || actual == &RType::Any
}

fn resolve_field(analyzer: &Analyzer, base: &RType, fname: &str) -> Option<RType> {
    if let RType::Named(name) = base {
        if let Some(info) = analyzer.structs.get(name) {
            return info
                .fields
                .iter()
                .find(|f| f.name == fname)
                .map(|f| f.ty.clone());
        }
    }
    None
}