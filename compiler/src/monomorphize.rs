use crate::ast::*;
use std::collections::{HashMap, HashSet};

/// L4: Monomorphization pass - expands generic structs into concrete versions.
/// 
/// This pass:
/// 1. Finds all generic struct definitions (those with ty_params)
/// 2. Finds all instantiations (StructInit with names like "Stack[Int]")
/// 3. For each instantiation, creates a concrete version with substituted types
/// 4. Returns a new program with concrete structs
pub fn monomorphize(program: &Program) -> Program {
    let mut mono = Monomorphizer::new();
    mono.run(program)
}

struct Monomorphizer {
    /// Generic struct definitions: name -> (ty_params, struct_def)
    generic_structs: HashMap<String, (Vec<TyParam>, StructDef)>,
    /// Concrete instantiations discovered: "Stack[Int]" -> concrete StructDef
    concrete_structs: HashMap<String, StructDef>,
    /// Concrete names per generic base, so `build_concrete_program` can splice
    /// each instantiation at its generic's position and preserve module order.
    base_to_concretes: HashMap<String, Vec<String>>,
    /// L4a: generic method definitions, keyed by base method name.
    generic_methods: HashMap<String, GenericMethodDef>,
    /// Concrete method clones per impl target, spliced into that impl.
    concrete_methods: HashMap<String, Vec<Method>>,
    /// L4: generic impl templates (`impl Stack[T]`), keyed by template target.
    generic_impls: HashMap<String, GenericImplDef>,
    /// Concrete impl clones per concrete instantiation ("Stack[Int]").
    concrete_impls: HashMap<String, Vec<ImplDef>>,
    /// Track which instantiations we've already processed
    processed: HashSet<String>,
}

/// L4a: a generic method and the impl it is defined on, so its clones can be
/// re-inserted at the right target.
#[derive(Clone)]
struct GenericMethodDef {
    target: String,
    ty_params: Vec<TyParam>,
    method: Method,
}

/// L4: a generic impl template such as `impl Stack[T]`, whose type parameters
/// are exactly the generic struct's own. Expanded once per concrete
/// instantiation of that struct (e.g. `impl Stack[Int]` with T -> Int).
#[derive(Clone)]
struct GenericImplDef {
    /// Generic struct base name, e.g. "Stack".
    base: String,
    /// Type-parameter name order of the struct (used to map args to params).
    params: Vec<String>,
    /// The template impl (target still `Stack[T]`).
    impl_def: ImplDef,
}

impl Monomorphizer {
    fn new() -> Self {
        Self {
            generic_structs: HashMap::new(),
            concrete_structs: HashMap::new(),
            base_to_concretes: HashMap::new(),
            generic_methods: HashMap::new(),
            concrete_methods: HashMap::new(),
            generic_impls: HashMap::new(),
            concrete_impls: HashMap::new(),
            processed: HashSet::new(),
        }
    }

    fn run(&mut self, program: &Program) -> Program {
        // Phase 1: Collect generic struct definitions and generic methods
        self.collect_generics(program);
        
        // Phase 2: Discover all instantiations and create concrete versions
        self.discover_instantiations(program);
        
        // Phase 3: Build new program with concrete structs
        self.build_concrete_program(program)
    }

    fn collect_generics(&mut self, program: &Program) {
        for item in &program.items {
            if let Item::Struct(s) = item {
                if !s.ty_params.is_empty() {
                    self.generic_structs.insert(
                        s.name.clone(),
                        (s.ty_params.clone(), s.clone()),
                    );
                }
            }
        }
        for item in &program.items {
            if let Item::Impl(im) = item {
                if let Some((base, args)) = parse_generic_name(&im.target) {
                    if let Some((ty_params, _)) = self.generic_structs.get(&base) {
                        let param_names: Vec<String> = ty_params
                            .iter()
                            .map(|p| p.name.clone())
                            .collect();
                        let is_template =
                            param_names.len() == args.len()
                                && param_names.iter().zip(&args).all(|(p, a)| p == a);
                        if is_template {
                            self.generic_impls.insert(
                                im.target.clone(),
                                GenericImplDef {
                                    base: base.clone(),
                                    params: param_names,
                                    impl_def: im.clone(),
                                },
                            );
                        }
                    }
                }
                for m in &im.methods {
                    if !m.ty_params.is_empty() {
                        self.generic_methods.insert(
                            m.name.clone(),
                            GenericMethodDef {
                                target: im.target.clone(),
                                ty_params: m.ty_params.clone(),
                                method: m.clone(),
                            },
                        );
                    }
                }
            }
        }
    }

    fn discover_instantiations(&mut self, program: &Program) {
        // Walk the entire program looking for StructInit with generic names
        for item in &program.items {
            self.walk_item(item);
        }
    }

    fn walk_item(&mut self, item: &Item) {
        match item {
            Item::Struct(_) | Item::State(_) | Item::Enum(_) | Item::ModuleTag(_) | Item::Import(_) | Item::Const(_) | Item::Global(_) | Item::ExternFn(_) => {}
            Item::ExportFn(e) => {
                for stmt in &e.body {
                    self.walk_stmt(stmt);
                }
            }
            Item::Impl(impl_def) => {
                for method in &impl_def.methods {
                    self.walk_method(method);
                }
            }
            Item::Trait(trait_def) => {
                for method in &trait_def.methods {
                    self.walk_method(method);
                }
            }
        }
    }

    fn walk_method(&mut self, method: &Method) {
        for stmt in &method.body {
            self.walk_stmt(stmt);
        }
    }

    fn walk_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let(l) => self.walk_expr(&l.value),
            Stmt::Assign(a) => self.walk_expr(&a.value),
            Stmt::Return(e, _, _, _) => {
                if let Some(e) = e {
                    self.walk_expr(e);
                }
            }
            Stmt::Expr(e, _, _, _) => self.walk_expr(e),
            Stmt::If(i) => {
                self.walk_expr(&i.condition);
                for s in &i.then_body {
                    self.walk_stmt(s);
                }
                if let Some(else_body) = &i.else_body {
                    for s in else_body {
                        self.walk_stmt(s);
                    }
                }
            }
            Stmt::Loop(l) => {
                if let Some(iter) = &l.iterable {
                    self.walk_expr(iter);
                }
                for s in &l.body {
                    self.walk_stmt(s);
                }
            }
            Stmt::Match(m) => {
                self.walk_expr(&m.value);
                for arm in &m.arms {
                    for s in &arm.body {
                        self.walk_stmt(s);
                    }
                }
            }
            Stmt::On(o) => {
                self.walk_expr(&o.event);
                for s in &o.body {
                    self.walk_stmt(s);
                }
            }
            Stmt::Emit(e) => {
                self.walk_expr(&e.event);
                if let Some(delay) = &e.delay {
                    self.walk_expr(delay);
                }
            }
            Stmt::Transition(e) => self.walk_expr(e),
            Stmt::Break | Stmt::Continue => {}
            Stmt::Region(r) => {
                for s in &r.body {
                    self.walk_stmt(s);
                }
            }
        }
    }

    fn walk_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Spawn(inner) => self.walk_expr(inner),
            Expr::Interp(parts) => {
                for part in parts {
                    if let InterpPart::Expr(hole, _) = part {
                        self.walk_expr(hole);
                    }
                }
            }
            Expr::StructInit(name, fields) => {
                // Check if this is a generic instantiation
                if let Some((base_name, type_args)) = parse_generic_name(name) {
                    if !self.processed.contains(name) {
                        self.processed.insert(name.clone());
                        self.create_concrete_struct(&base_name, &type_args, name);
                    }
                }
                // Walk field values
                for (_, value) in fields {
                    self.walk_expr(value);
                }
            }
            Expr::Binary(_, l, r) => {
                self.walk_expr(l);
                self.walk_expr(r);
            }
            Expr::Unary(_, e) => self.walk_expr(e),
            Expr::Call(callee, args) => {
                self.walk_expr(callee);
                for arg in args {
                    self.walk_expr(arg);
                }
            }
            Expr::MethodCall(receiver, name, args) => {
                // L4a: a generic method call `obj.m[T1, T2](...)` carries its
                // type args inside the method name string (like generic struct
                // names). Clone the matching generic method definition into a
                // concrete version for each distinct instantiation.
                if let Some((base, type_args)) = parse_generic_name(name) {
                    if let Some(gm) = self.generic_methods.get(&base).cloned() {
                        if gm.ty_params.len() == type_args.len()
                            && !self.processed.contains(name)
                        {
                            self.processed.insert(name.clone());
                            self.create_concrete_method(&gm, &type_args, name);
                        }
                    }
                }
                self.walk_expr(receiver);
                for arg in args {
                    self.walk_expr(arg);
                }
            }
            Expr::Field(base, _) => self.walk_expr(base),
            Expr::Index(base, idx) => {
                self.walk_expr(base);
                self.walk_expr(idx);
            }
            Expr::List(elements) => {
                for e in elements {
                    self.walk_expr(e);
                }
            }
            Expr::Map(pairs) => {
                for (k, v) in pairs {
                    self.walk_expr(k);
                    self.walk_expr(v);
                }
            }
            Expr::Old(e) => self.walk_expr(e),
            Expr::Ok(Some(e)) | Expr::Err(Some(e)) | Expr::Some(Some(e)) => self.walk_expr(e),
            Expr::Ok(None) | Expr::Err(None) | Expr::Some(None) | Expr::None => {}
            Expr::Try(e) => self.walk_expr(e),
            Expr::Range(lo, hi) => {
                self.walk_expr(lo);
                self.walk_expr(hi);
            }
            Expr::Lambda(l) => {
                match &l.body {
                    LambdaBody::Expr(e) => self.walk_expr(e),
                    LambdaBody::Block(stmts) => {
                        for stmt in stmts {
                            self.walk_stmt(stmt);
                        }
                    }
                }
            }
            Expr::Match(me) => {
                self.walk_expr(&me.value);
                for arm in &me.arms {
                    if let Some(g) = &arm.guard {
                        self.walk_expr(g);
                    }
                    self.walk_expr(&arm.body);
                }
            }
            Expr::Block(b) => {
                for stmt in &b.stmts {
                    self.walk_stmt(stmt);
                }
            }
            Expr::If(i) => {
                self.walk_expr(&i.condition);
                for branch in [&i.then_body, &i.else_body] {
                    for stmt in branch {
                        self.walk_stmt(stmt);
                    }
                }
            }
            Expr::Region(r) => {
                for stmt in &r.body {
                    self.walk_stmt(stmt);
                }
            }
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::Ident(_)
            | Expr::Null
            | Expr::Out(_) => {}
            Expr::TraitRef(inner, _) => {
                self.walk_expr(inner);
            }
        }
    }

    fn create_concrete_struct(&mut self, base_name: &str, type_args: &[String], concrete_name: &str) {
        if let Some((ty_params, generic_def)) = self.generic_structs.get(base_name) {
            if ty_params.len() != type_args.len() {
                // Arity mismatch - will be caught by semantic analysis
                return;
            }

            // Create substitution map: T -> Int, U -> String, etc.
            let mut subst: HashMap<String, String> = ty_params
                .iter()
                .zip(type_args.iter())
                .map(|(param, arg)| (param.name.clone(), arg.clone()))
                .collect();
            subst.insert(base_name.to_string(), concrete_name.to_string());

            // Substitute types in fields
            let concrete_fields: Vec<Field> = generic_def
                .fields
                .iter()
                .map(|f| {
                    Field {
                        name: f.name.clone(),
                        ty: substitute_type(&f.ty, &subst),
                        mutable: f.mutable,
                        visibility: f.visibility.clone(),
                    }
                })
                .collect();

            let concrete_struct = StructDef {
                name: concrete_name.to_string(),
                ty_params: vec![], // Concrete, no params
                fields: concrete_fields,
                line: generic_def.line,
                col: generic_def.col,
                visibility: generic_def.visibility.clone(),
                is_actor: generic_def.is_actor,
                repr_c: generic_def.repr_c,
                derives: Vec::new(),
            };

            self.concrete_structs.insert(concrete_name.to_string(), concrete_struct);
            self.base_to_concretes
                .entry(base_name.to_string())
                .or_default()
                .push(concrete_name.to_string());

            // L4: expand generic impl templates (`impl Stack[T]`) into concrete
            // impls for this instantiation (`impl Stack[Int]`), substituting the
            // struct's type parameters in every method.
            for gi in self.generic_impls.values() {
                if gi.base != base_name {
                    continue;
                }
                if gi.params.len() != type_args.len() {
                    continue;
                }
                let mut impl_def = gi.impl_def.clone();
                impl_def.target = concrete_name.to_string();
                for method in &mut impl_def.methods {
                    for p in &mut method.params {
                        p.ty = substitute_type(&p.ty, &subst);
                    }
                    if let Some(ret) = &mut method.ret_ty {
                        *ret = substitute_type(ret, &subst);
                    }
                    if let Some(req) = &mut method.requires {
                        substitute_expr_types(req, &subst);
                    }
                    if let Some(ens) = &mut method.ensures {
                        substitute_expr_types(ens, &subst);
                    }
                    for stmt in &mut method.body {
                        substitute_stmt_types(stmt, &subst);
                    }
                }
                self.concrete_impls
                    .entry(concrete_name.to_string())
                    .or_default()
                    .push(impl_def);
            }
        }
    }

    /// L4a: materialize one concrete instantiation of a generic method, e.g.
    /// `first[T]` called as `first[Int]` -> a `first[Int]` method whose param
    /// and return types (and body type annotations) have T replaced by Int.
    fn create_concrete_method(
        &mut self,
        gm: &GenericMethodDef,
        type_args: &[String],
        concrete_name: &str,
    ) {
        let subst: HashMap<String, String> = gm
            .ty_params
            .iter()
            .zip(type_args.iter())
            .map(|(param, arg)| (param.name.clone(), arg.clone()))
            .collect();

        let mut method = gm.method.clone();
        method.name = concrete_name.to_string();
        method.ty_params = Vec::new();
        for p in &mut method.params {
            p.ty = substitute_type(&p.ty, &subst);
        }
        if let Some(ret) = &method.ret_ty {
            method.ret_ty = Some(substitute_type(ret, &subst));
        }
        for stmt in &mut method.body {
            substitute_stmt_types(stmt, &subst);
        }

        self.concrete_methods
            .entry(gm.target.clone())
            .or_default()
            .push(method);
    }

    fn build_concrete_program(&self, program: &Program) -> Program {
        let mut new_items = Vec::new();

        for item in &program.items {
            match item {
                Item::Struct(s) => {
                    if s.ty_params.is_empty() {
                        // Non-generic struct, keep as-is
                        new_items.push(item.clone());
                    } else {
                        // Keep the original generic struct definition for bound checking
                        new_items.push(item.clone());
                        // Also add concrete instantiations
                        if let Some(names) = self.base_to_concretes.get(&s.name) {
                            for n in names {
                                if let Some(sd) = self.concrete_structs.get(n) {
                                    new_items.push(Item::Struct(sd.clone()));
                                }
                                if let Some(impls) = self.concrete_impls.get(n) {
                                    for imp in impls {
                                        new_items.push(Item::Impl(imp.clone()));
                                    }
                                }
                            }
                        }
                    }
                }
                Item::Impl(impl_def) => {
                    // Impls on generic structs stay unsupported (L4a) — skip.
                    if self.generic_structs.contains_key(&impl_def.target) {
                        continue;
                    }
                    // L4: `impl Stack[T]` is a template, not a real impl — its
                    // concrete clones are spliced in above next to the structs.
                    if self.generic_impls.contains_key(&impl_def.target) {
                        continue;
                    }
                    // L4a: drop generic method definitions (only their concrete
                    // clones are compiled) and splice in every discovered clone.
                    let mut im = (*impl_def).clone();
                    im.methods.retain(|m| m.ty_params.is_empty());
                    if let Some(clones) = self.concrete_methods.get(&im.target) {
                        im.methods.extend(clones.iter().cloned());
                    }
                    new_items.push(Item::Impl(im));
                }
                _ => {
                    new_items.push(item.clone());
                }
            }
        }

        // Add any concrete struct definitions not tied to a discovered
        // instantiation (defensive; normally every concrete has a base).
        for n in self.base_to_concretes.values().flatten() {
            if let Some(sd) = self.concrete_structs.get(n) {
                new_items.push(Item::Struct(sd.clone()));
            }
        }

        Program { items: new_items }
    }
}

/// Parse a generic name like "Stack[Int]" into ("Stack", ["Int"])
pub(crate) fn parse_generic_name(name: &str) -> Option<(String, Vec<String>)> {
    let open = name.find('[')?;
    let close = name.rfind(']')?;
    if open >= close {
        return None;
    }

    let base = &name[..open];
    let args_str = &name[open + 1..close];
    
    // Split by comma, handling nested generics
    let args = split_type_args(args_str);
    
    Some((base.to_string(), args))
}

/// Split type arguments by comma, respecting nested brackets
fn split_type_args(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut depth = 0;

    for ch in s.chars() {
        match ch {
            '[' => {
                depth += 1;
                current.push(ch);
            }
            ']' => {
                depth -= 1;
                current.push(ch);
            }
            ',' if depth == 0 => {
                args.push(current.trim().to_string());
                current = String::new();
            }
            _ => {
                current.push(ch);
            }
        }
    }

    if !current.trim().is_empty() {
        args.push(current.trim().to_string());
    }

    args
}

/// Rebuild a structured `Type` from a substitution string. Built-in generic
/// names (`List[Int]`, `Option[String]`) map back to their structured AST
/// nodes; user generic names (`Box[Int]`) stay flat named refs.
fn name_to_type(s: &str) -> Type {
    let open = match s.find('[') {
        Some(i) => i,
        None => return Type::Named(s.to_string()),
    };
    let close = s.rfind(']').unwrap_or(s.len() - 1);
    if open + 1 >= close {
        return Type::Named(s.to_string());
    }
    let base = &s[..open];
    let args_str = &s[open + 1..close];
    let args = split_type_args(args_str);
    match (base, args.len()) {
        ("Option", 1) => Type::Option(Box::new(name_to_type(&args[0]))),
        ("List", 1) => Type::List(Box::new(name_to_type(&args[0]))),
        ("Map", 2) => Type::Map(Box::new(name_to_type(&args[0])), Box::new(name_to_type(&args[1]))),
        ("Result", 2) => Type::Result(Box::new(name_to_type(&args[0])), Box::new(name_to_type(&args[1]))),
        _ => Type::Named(s.to_string()),
    }
}

/// Substitute type parameters in a type using the substitution map
pub(crate) fn substitute_type(ty: &Type, subst: &HashMap<String, String>) -> Type {
    match ty {
        Type::Named(name) => {
            if let Some(replacement) = subst.get(name) {
                name_to_type(replacement)
            } else {
                ty.clone()
            }
        }
        Type::List(inner) => Type::List(Box::new(substitute_type(inner, subst))),
        Type::Map(k, v) => Type::Map(
            Box::new(substitute_type(k, subst)),
            Box::new(substitute_type(v, subst)),
        ),
        Type::Option(inner) => Type::Option(Box::new(substitute_type(inner, subst))),
        Type::Result(t, e) => Type::Result(
            Box::new(substitute_type(t, subst)),
            Box::new(substitute_type(e, subst)),
        ),
        Type::Func(params, ret) => Type::Func(
            params.iter().map(|p| substitute_type(p, subst)).collect(),
            Box::new(substitute_type(ret, subst)),
        ),
        Type::TraitRef(name) => {
            if let Some(replacement) = subst.get(name) {
                Type::TraitRef(replacement.clone())
            } else {
                ty.clone()
            }
        }
        // I2: a phantom tag is never a type parameter.
        Type::Handle(tag) => Type::Handle(tag.clone()),
    }
}

/// Substitute generic-method type parameters in a statement's type
/// annotations (`let x: T = ...`), recursing into nested statements.
fn substitute_stmt_types(stmt: &mut Stmt, subst: &HashMap<String, String>) {
    match stmt {
        Stmt::Let(l) => {
            if let Some(ty) = &l.ty {
                l.ty = Some(substitute_type(ty, subst));
            }
        }
        Stmt::Assign(_) => {}
        Stmt::Return(e, _, _, _) => {
            if let Some(e) = e {
                substitute_expr_types(e, subst);
            }
        }
        Stmt::Expr(e, _, _, _) => substitute_expr_types(e, subst),
        Stmt::If(i) => {
            substitute_expr_types(&mut i.condition, subst);
            for s in &mut i.then_body {
                substitute_stmt_types(s, subst);
            }
            if let Some(else_body) = &mut i.else_body {
                for s in else_body {
                    substitute_stmt_types(s, subst);
                }
            }
        }
        Stmt::Loop(l) => {
            if let Some(iter) = &mut l.iterable {
                substitute_expr_types(iter, subst);
            }
            for s in &mut l.body {
                substitute_stmt_types(s, subst);
            }
        }
        Stmt::Match(m) => {
            substitute_expr_types(&mut m.value, subst);
            for arm in &mut m.arms {
                for s in &mut arm.body {
                    substitute_stmt_types(s, subst);
                }
            }
        }
        Stmt::On(o) => {
            substitute_expr_types(&mut o.event, subst);
            for s in &mut o.body {
                substitute_stmt_types(s, subst);
            }
        }
        Stmt::Emit(e) => {
            substitute_expr_types(&mut e.event, subst);
            if let Some(delay) = &mut e.delay {
                substitute_expr_types(delay, subst);
            }
        }
        Stmt::Transition(e) => substitute_expr_types(e, subst),
        Stmt::Break | Stmt::Continue => {}
        Stmt::Region(r) => {
            for s in &mut r.body {
                substitute_stmt_types(s, subst);
            }
        }
    }
}

fn substitute_expr_types(expr: &mut Expr, subst: &HashMap<String, String>) {
    let children: Vec<&mut Expr> = match expr {
        Expr::Spawn(inner) => vec![&mut **inner],
        Expr::StructInit(name, fields) => {
            if let Some(concrete) = subst.get(name) {
                *name = concrete.clone();
            }
            fields.iter_mut().map(|(_, v)| v).collect()
        }
        Expr::Binary(_, l, r) => vec![&mut **l, &mut **r],
        Expr::Unary(_, e) => vec![&mut **e],
        Expr::Call(callee, args) => {
            let mut v = vec![&mut **callee];
            v.extend(args.iter_mut());
            v
        }
        Expr::MethodCall(receiver, _, args) => {
            let mut v = vec![&mut **receiver];
            v.extend(args.iter_mut());
            v
        }
        Expr::Field(base, _) => vec![&mut **base],
        Expr::Index(base, idx) => vec![&mut **base, &mut **idx],
        Expr::List(elements) => elements.iter_mut().collect(),
        Expr::Map(pairs) => pairs.iter_mut().map(|(_, v)| v).collect(),
        Expr::Old(e) => vec![&mut **e],
        Expr::Ok(Some(e)) | Expr::Err(Some(e)) | Expr::Some(Some(e)) => vec![&mut **e],
        Expr::Try(e) => vec![&mut **e],
        Expr::Range(lo, hi) => vec![&mut **lo, &mut **hi],
        Expr::Lambda(l) => match &mut l.body {
            LambdaBody::Expr(e) => vec![&mut **e],
            LambdaBody::Block(stmts) => {
                for s in stmts {
                    substitute_stmt_types(s, subst);
                }
                vec![]
            }
        },
        Expr::Match(me) => {
            let mut v = vec![&mut me.value];
            for arm in &mut me.arms {
                if let Some(g) = &mut arm.guard {
                    v.push(g);
                }
                v.push(&mut arm.body);
            }
            v
        }
        Expr::Block(b) => {
            for s in &mut b.stmts {
                substitute_stmt_types(s, subst);
            }
            vec![]
        }
        Expr::If(i) => {
            substitute_expr_types(&mut i.condition, subst);
            for branch in [&mut i.then_body, &mut i.else_body] {
                for s in branch {
                    substitute_stmt_types(s, subst);
                }
            }
            vec![]
        }
        Expr::Region(r) => {
            for s in &mut r.body {
                substitute_stmt_types(s, subst);
            }
            vec![]
        }
        Expr::Ok(None) | Expr::Err(None) | Expr::Some(None) | Expr::None | Expr::Int(_)
        | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Ident(_) | Expr::Null
        | Expr::Out(_) => vec![],
        Expr::Interp(parts) => parts
            .iter_mut()
            .filter_map(|p| match p {
                InterpPart::Expr(e, _) => Some(&mut *e),
                InterpPart::Lit(_) => None,
            })
            .collect(),
        Expr::TraitRef(inner, _) => vec![&mut **inner],
    };
    for child in children {
        substitute_expr_types(child, subst);
    }
}
