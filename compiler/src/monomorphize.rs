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
    generic_structs: HashMap<String, (Vec<String>, StructDef)>,
    /// Concrete instantiations discovered: "Stack[Int]" -> concrete StructDef
    concrete_structs: HashMap<String, StructDef>,
    /// Concrete names per generic base, so `build_concrete_program` can splice
    /// each instantiation at its generic's position and preserve module order.
    base_to_concretes: HashMap<String, Vec<String>>,
    /// Track which instantiations we've already processed
    processed: HashSet<String>,
}

impl Monomorphizer {
    fn new() -> Self {
        Self {
            generic_structs: HashMap::new(),
            concrete_structs: HashMap::new(),
            base_to_concretes: HashMap::new(),
            processed: HashSet::new(),
        }
    }

    fn run(&mut self, program: &Program) -> Program {
        // Phase 1: Collect generic struct definitions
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
    }

    fn discover_instantiations(&mut self, program: &Program) {
        // Walk the entire program looking for StructInit with generic names
        for item in &program.items {
            self.walk_item(item);
        }
    }

    fn walk_item(&mut self, item: &Item) {
        match item {
            Item::Struct(_) | Item::State(_) | Item::ModuleTag(_) | Item::Import(_) | Item::Const(_) | Item::ExternFn(_) => {}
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
        }
    }

    fn walk_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Spawn(inner) => self.walk_expr(inner),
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
            Expr::MethodCall(receiver, _, args) => {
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
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Ident(_) => {}
        }
    }

    fn create_concrete_struct(&mut self, base_name: &str, type_args: &[String], concrete_name: &str) {
        if let Some((ty_params, generic_def)) = self.generic_structs.get(base_name) {
            if ty_params.len() != type_args.len() {
                // Arity mismatch - will be caught by semantic analysis
                return;
            }

            // Create substitution map: T -> Int, U -> String, etc.
            let subst: HashMap<String, String> = ty_params
                .iter()
                .zip(type_args.iter())
                .map(|(param, arg)| (param.clone(), arg.clone()))
                .collect();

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
            };

            self.concrete_structs.insert(concrete_name.to_string(), concrete_struct);
            self.base_to_concretes
                .entry(base_name.to_string())
                .or_default()
                .push(concrete_name.to_string());
        }
    }

    fn build_concrete_program(&self, program: &Program) -> Program {
        let mut new_items = Vec::new();

        for item in &program.items {
            match item {
                Item::Struct(s) => {
                    if s.ty_params.is_empty() {
                        // Non-generic struct, keep as-is
                        new_items.push(item.clone());
                    } else if let Some(names) = self.base_to_concretes.get(&s.name) {
                        // Replace the generic definition with its concrete
                        // instantiations, in place, so each keeps the module
                        // position of the generic it came from.
                        for n in names {
                            if let Some(sd) = self.concrete_structs.get(n) {
                                new_items.push(Item::Struct(sd.clone()));
                            }
                        }
                    }
                }
                Item::Impl(impl_def) => {
                    // For now, skip impls on generic structs
                    // TODO: monomorphize impls too
                    if !self.generic_structs.contains_key(&impl_def.target) {
                        new_items.push(item.clone());
                    }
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
fn parse_generic_name(name: &str) -> Option<(String, Vec<String>)> {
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

/// Substitute type parameters in a type using the substitution map
fn substitute_type(ty: &Type, subst: &HashMap<String, String>) -> Type {
    match ty {
        Type::Named(name) => {
            if let Some(replacement) = subst.get(name) {
                Type::Named(replacement.clone())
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
    }
}
