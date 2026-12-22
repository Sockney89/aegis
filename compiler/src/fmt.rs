use crate::ast::*;

pub fn format_program(p: &Program) -> String {
    let mut f = Formatter { out: String::new(), indent: 0 };
    f.fmt_program(p);
    f.out
}

fn fmt_ty_params(params: &[TyParam]) -> String {
    if params.is_empty() {
        String::new()
    } else {
        let inner: Vec<String> = params
            .iter()
            .map(|p| {
                if p.bounds.is_empty() {
                    p.name.clone()
                } else {
                    format!("{}: {}", p.name, p.bounds.join(" + "))
                }
            })
            .collect();
        format!("[{}]", inner.join(", "))
    }
}

struct Formatter {
    out: String,
    indent: usize,
}

impl Formatter {
    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
    }

    fn writeln_indent(&mut self, s: &str) {
        self.write_indent();
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn fmt_if(&mut self, i: &IfStmt) {
        self.write_indent();
        self.out.push_str(&format!("if {} {{\n", fmt_expr(&i.condition, 0)));
        self.indent += 1;
        self.fmt_stmts(&i.then_body);
        self.indent -= 1;
        self.fmt_else_tail(&i.else_body);
    }

    /// Prints the `else` tail. An `else` whose body is exactly one `if` is the
    /// canonical `else if` chain (the parser desugars it to a nested block).
    fn fmt_else_tail(&mut self, else_body: &Option<Vec<Stmt>>) {
        match else_body {
            None => self.writeln_indent("}"),
            Some(bs) if bs.len() == 1 && matches!(bs[0], Stmt::If(_)) => {
                let Stmt::If(inner) = &bs[0] else { return };
                self.write_indent();
                self.out
                    .push_str(&format!("}} else if {} {{\n", fmt_expr(&inner.condition, 0)));
                self.indent += 1;
                self.fmt_stmts(&inner.then_body);
                self.indent -= 1;
                self.fmt_else_tail(&inner.else_body);
            }
            Some(bs) => {
                self.write_indent();
                self.out.push_str("} else {\n");
                self.indent += 1;
                self.fmt_stmts(bs);
                self.indent -= 1;
                self.writeln_indent("}");
            }
        }
    }

    fn fmt_program(&mut self, p: &Program) {
        for (idx, item) in p.items.iter().enumerate() {
            if idx > 0 {
                self.out.push('\n');
            }
            self.fmt_item(item);
        }
    }

    fn fmt_item(&mut self, item: &Item) {
        match item {
            Item::ModuleTag(m) => {
                self.writeln_indent(&format!("@module {}", m.name));
            }
            Item::Import(i) => {
                self.writeln_indent(&format!("import @{}", i.module));
            }
            Item::Const(c) => {
                let ann = c
                    .ty
                    .as_ref()
                    .map(|t| format!(": {}", fmt_type(t)))
                    .unwrap_or_default();
                self.writeln_indent(&format!("const {}{} = {}", c.name, ann, fmt_expr(&c.value, 0)));
            }
            Item::Global(g) => {
                let mutkw = if g.mutable { "mut " } else { "" };
                let ann = g
                    .ty
                    .as_ref()
                    .map(|t| format!(": {}", fmt_type(t)))
                    .unwrap_or_default();
                let init = g
                    .value
                    .as_ref()
                    .map(|v| format!(" = {}", fmt_expr(v, 0)))
                    .unwrap_or_default();
                self.writeln_indent(&format!("let {}{}{}{}", mutkw, g.name, ann, init));
            }
            Item::Struct(s) => {
                if !s.derives.is_empty() {
                    self.writeln_indent(&format!("@derive({})", s.derives.join(", ")));
                }
                self.write_indent();
                let vis = if matches!(s.visibility, Visibility::Public) { "pub " } else { "" };
                let kind = if s.repr_c {
                    "extern struct"
                } else if s.is_actor { "actor" } else { "struct" };
                let ty_params = fmt_ty_params(&s.ty_params);
                self.out.push_str(&format!("{}{} {}{} {{\n", vis, kind, s.name, ty_params));
                self.indent += 1;
                for f in &s.fields {
                    let mut prefix = String::new();
                    if matches!(f.visibility, Visibility::Public) {
                        prefix.push_str("pub ");
                    }
                    if f.mutable {
                        prefix.push_str("mut ");
                    }
                    self.writeln_indent(&format!("{}{}: {}", prefix, f.name, fmt_type(&f.ty)));
                }
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Item::State(s) => {
                self.write_indent();
                self.out.push_str(&format!("state {} {{\n", s.name));
                self.indent += 1;
                for (i, v) in s.variants.iter().enumerate() {
                    let mut line = v.clone();
                    if i + 1 < s.variants.len() {
                        line.push(',');
                    }
                    self.writeln_indent(&line);
                }
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Item::Enum(e) => {
                self.write_indent();
                self.out.push_str(&format!("enum {} {{\n", e.name));
                self.indent += 1;
                for (i, v) in e.variants.iter().enumerate() {
                    let mut line = v.name.clone();
                    if !v.fields.is_empty() {
                        let fs: Vec<String> = v.fields.iter().map(fmt_type).collect();
                        line.push_str(&format!("({})", fs.join(", ")));
                    }
                    if i + 1 < e.variants.len() {
                        line.push(',');
                    }
                    self.writeln_indent(&line);
                }
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Item::Impl(imp) => {
                self.write_indent();
                let head = match (&imp.trait_name, &imp.state) {
                    (Some(t), Some(st)) => format!("impl {} for {} @ {} {{\n", t, imp.target, st),
                    (Some(t), None) => format!("impl {} for {} {{\n", t, imp.target),
                    (None, Some(st)) => format!("impl {} @ {} {{\n", imp.target, st),
                    (None, None) => format!("impl {} {{\n", imp.target),
                };
                self.out.push_str(&head);
                self.indent += 1;
                for (i, m) in imp.methods.iter().enumerate() {
                    if i > 0 {
                        self.out.push('\n');
                    }
                    self.fmt_method(m);
                }
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Item::Trait(t) => {
                self.write_indent();
                let ty_params = fmt_ty_params(&t.ty_params);
                self.out.push_str(&format!("trait {}{} {{\n", t.name, ty_params));
                self.indent += 1;
                for (i, m) in t.methods.iter().enumerate() {
                    if i > 0 {
                        self.out.push('\n');
                    }
                    self.fmt_trait_method(m);
                }
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Item::ExternFn(e) => {
                self.write_indent();
                self.out.push_str(&format!("extern \"C\" fn {}(", e.name));
                self.fmt_params(&e.params);
                self.out.push(')');
                let ret = e.ret_ty.as_ref()
                    .map(|t| format!(" -> {}", fmt_type(t)))
                    .unwrap_or_default();
                self.out.push_str(&format!("{}\n", ret));
            }
            Item::ExportFn(e) => {
                self.write_indent();
                self.out.push_str(&format!("export fn {}(", e.name));
                self.fmt_params(&e.params);
                self.out.push(')');
                if let Some(ret) = &e.ret_ty {
                    self.out.push_str(&format!(" -> {}", fmt_type(ret)));
                }
                self.out.push_str(" {\n");
                self.indent += 1;
                self.fmt_stmts(&e.body);
                self.indent -= 1;
                self.writeln_indent("}");
            }
        }
    }

    /// Trait methods are declarations: contracts + signature, no body.
    fn fmt_trait_method(&mut self, m: &Method) {
        if let Some(req) = &m.requires {
            self.writeln_indent(&format!("requires {}", fmt_expr(req, 0)));
        }
        if let Some(ens) = &m.ensures {
            self.writeln_indent(&format!("ensures {}", fmt_expr(ens, 0)));
        }
        self.write_indent();
        let ty_params = fmt_ty_params(&m.ty_params);
        self.out.push_str(&format!("fn {}{}(", m.name, ty_params));
        self.fmt_params(&m.params);
        self.out.push(')');
        if let Some(ret) = &m.ret_ty {
            self.out.push_str(&format!(" -> {}", fmt_type(ret)));
        }
        self.out.push('\n');
    }

    fn fmt_method(&mut self, m: &Method) {
        if let Some(req) = &m.requires {
            self.writeln_indent(&format!("requires {}", fmt_expr(req, 0)));
        }
        if let Some(ens) = &m.ensures {
            self.writeln_indent(&format!("ensures {}", fmt_expr(ens, 0)));
        }
        self.write_indent();
        let ty_params = fmt_ty_params(&m.ty_params);
        self.out.push_str(&format!("fn {}{}(", m.name, ty_params));
        self.fmt_params(&m.params);
        self.out.push(')');
        if let Some(ret) = &m.ret_ty {
            self.out.push_str(&format!(" -> {}", fmt_type(ret)));
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        self.fmt_stmts(&m.body);
        self.indent -= 1;
        self.writeln_indent("}");
    }

    fn fmt_params(&mut self, params: &[Param]) {
        for (i, p) in params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            if p.name == "self" && matches!(p.ty, Type::Named(ref s) if s == "Self") {
                if p.is_mut {
                    self.out.push_str("mut ");
                }
                self.out.push_str("self");
            } else {
                if p.is_mut {
                    self.out.push_str("mut ");
                }
                if p.is_out {
                    self.out.push_str("out ");
                }
                self.out.push_str(&format!("{}: {}", p.name, fmt_type(&p.ty)));
            }
        }
    }

    fn fmt_stmts(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            self.fmt_stmt(s);
        }
    }

    fn fmt_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let(l) => {
                self.write_indent();
                let mut line = "let ".to_string();
                if l.mutable {
                    line.push_str("mut ");
                }
                line.push_str(&l.name);
                if let Some(ty) = &l.ty {
                    line.push_str(&format!(": {}", fmt_type(ty)));
                }
                line.push_str(&format!(" = {}", fmt_expr(&l.value, 0)));
                self.out.push_str(&line);
                self.out.push('\n');
            }
            Stmt::Assign(a) => {
                self.write_indent();
                self.out.push_str(&format!("{} = {}", fmt_expr(&a.target, 0), fmt_expr(&a.value, 0)));
                self.out.push('\n');
            }
            Stmt::Return(Some(e), _, _, _) => {
                self.writeln_indent(&format!("return {}", fmt_expr(e, 0)));
            }
            Stmt::Return(None, _, _, _) => {
                self.writeln_indent("return");
            }
            Stmt::Emit(e) => {
                let delay_str = e.delay.as_ref()
                    .map(|d| format!(" after {}", fmt_expr(d, 0)))
                    .unwrap_or_default();
                self.writeln_indent(&format!("emit {}{}", fmt_expr(&e.event, 0), delay_str));
            }
            Stmt::On(o) => {
                self.write_indent();
                let name = match &o.event {
                    Expr::Ident(n) => n.clone(),
                    other => fmt_expr(other, 0),
                };
                self.out.push_str(&format!("on {}(", name));
                self.fmt_params(&o.params);
                self.out.push_str(") {\n");
                self.indent += 1;
                self.fmt_stmts(&o.body);
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Stmt::Loop(l) => {
                self.write_indent();
                if let (Some((k, v)), Some(iterable)) = (&l.pair, &l.iterable) {
                    self.out.push_str(&format!(
                        "loop ({}, {}) in {} {{\n",
                        k,
                        v,
                        fmt_expr(iterable, 0)
                    ));
                } else if let (Some(item), Some(iterable)) = (&l.item, &l.iterable) {
                    self.out.push_str(&format!("loop {} in {} {{\n", item, fmt_expr(iterable, 0)));
                } else {
                    self.out.push_str("loop {\n");
                }
                self.indent += 1;
                self.fmt_stmts(&l.body);
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Stmt::If(i) => {
                self.fmt_if(i);
            }
            Stmt::Match(m) => {
                self.write_indent();
                self.out.push_str(&format!("match {} {{\n", fmt_expr(&m.value, 0)));
                self.indent += 1;
                for arm in &m.arms {
                    self.write_indent();
                    let pats: Vec<String> =
                        arm.all_patterns().map(|p| fmt_expr(p, 0)).collect();
                    let guard = arm
                        .guard
                        .as_ref()
                        .map(|g| format!(" if {}", fmt_expr(g, 0)))
                        .unwrap_or_default();
                    self.out.push_str(&format!("{}{} => {{\n", pats.join(" | "), guard));
                    self.indent += 1;
                    self.fmt_stmts(&arm.body);
                    self.indent -= 1;
                    self.writeln_indent("}");
                }
                self.indent -= 1;
                self.writeln_indent("}");
            }
            Stmt::Expr(e, _, _, _) => {
                self.write_indent();
                // At statement position these would re-parse as the statement
                // form (or fail), so the canonical form keeps the parens.
                let text = match e {
                    Expr::Match(_) | Expr::If(_) | Expr::Region(_) => {
                        format!("({})", fmt_expr(e, 0))
                    }
                    _ => fmt_expr(e, 0),
                };
                self.out.push_str(&text);
                self.out.push('\n');
            }
            Stmt::Break => self.writeln_indent("break"),
            Stmt::Continue => self.writeln_indent("continue"),
            Stmt::Transition(e) => {
                self.writeln_indent(&format!("transition {}", fmt_expr(e, 0)));
            }
            Stmt::Region(r) => {
                self.writeln_indent("region {");
                self.indent += 1;
                self.fmt_stmts(&r.body);
                self.indent -= 1;
                self.writeln_indent("}");
            }
        }
    }
}

fn fmt_type(t: &Type) -> String {
    match t {
        Type::Named(s) => s.clone(),
        Type::Handle(tag) => format!("Handle[{}]", tag),
        Type::Option(inner) => format!("Option[{}]", fmt_type(inner)),
        Type::Result(ok, err) => format!("Result[{}, {}]", fmt_type(ok), fmt_type(err)),
        Type::List(inner) => format!("List[{}]", fmt_type(inner)),
        Type::Map(k, v) => format!("Map[{}, {}]", fmt_type(k), fmt_type(v)),
        Type::Func(params, ret) => format!(
            "fn({}) -> {}",
            params.iter().map(fmt_type).collect::<Vec<_>>().join(", "),
            fmt_type(ret)
        ),
        Type::TraitRef(name) => format!("&{}", name),
    }
}

fn op_prec(op: &BinaryOp) -> u8 {
    match op {
        BinaryOp::Or => 1,
        BinaryOp::And => 2,
        BinaryOp::Bor => 3,
        BinaryOp::Bxor => 4,
        BinaryOp::Band => 5,
        BinaryOp::Eq | BinaryOp::Ne => 6,
        BinaryOp::Lt | BinaryOp::Lte | BinaryOp::Gt | BinaryOp::Gte => 7,
        BinaryOp::Shl | BinaryOp::Shr => 8,
        BinaryOp::Add | BinaryOp::Sub => 9,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => 10,
    }
}

fn op_str(op: &BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Shl => "<<",
        BinaryOp::Shr => ">>",
        BinaryOp::Band => "&",
        BinaryOp::Bxor => "^",
        BinaryOp::Bor => "|",
        BinaryOp::Eq => "==",
        BinaryOp::Ne => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::Lte => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Gte => ">=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
    }
}

fn wrap_if(cond: bool, s: &str) -> String {
    if cond {
        format!("({})", s)
    } else {
        s.to_string()
    }
}

/// L6: canonical spellings for a format specifier, e.g. `.3f` -> `.3f`,
/// `>8` -> `>8`, `05d` -> `05d`.
fn fmt_format_spec(spec: &crate::ast::FormatSpec) -> String {
    use crate::ast::{Align, SpecType};
    let mut out = String::new();
    // Zero-padding is spelled `0NN` (fill '0' + right align collapses into the
    // width's leading zero).
    let zero_pad = spec.fill == Some('0') && spec.align == Some(Align::Right);
    if !zero_pad {
        match spec.align {
            Some(Align::Left) => {
                if let Some(f) = spec.fill {
                    out.push(f);
                }
                out.push('<');
            }
            Some(Align::Right) => {
                if let Some(f) = spec.fill {
                    out.push(f);
                }
                out.push('>');
            }
            Some(Align::Center) => {
                if let Some(f) = spec.fill {
                    out.push(f);
                }
                out.push('^');
            }
            None => {}
        }
    }
    if let Some(w) = spec.width {
        if zero_pad {
            out.push_str(&format!("0{}", w));
        } else {
            out.push_str(&w.to_string());
        }
    }
    if let Some(p) = spec.precision {
        out.push('.');
        out.push_str(&p.to_string());
    }
    // `g` is the implicit default (`str()` for Float); only explicit f/d/s
    // are printed so the canonical form reads naturally.
    match spec.ty {
        SpecType::F => out.push('f'),
        SpecType::D => out.push('d'),
        SpecType::S => out.push('s'),
        SpecType::G => {}
    }
    out
}

fn fmt_expr(e: &Expr, prec: u8) -> String {
    match e {
        Expr::Int(n) => n.to_string(),
        Expr::Float(f) => {
            let s = f.to_string();
            if s.contains('.') {
                s
            } else {
                format!("{}.0", s)
            }
        }
        Expr::Str(s) => format!("\"{}\"", escape_string(s)),
        Expr::Interp(parts) => {
            let mut body = String::new();
            for part in parts {
                match part {
                    InterpPart::Lit(lit) => body.push_str(&escape_string(lit)),
                    InterpPart::Expr(hole, spec) => {
                        body.push('{');
                        body.push_str(&fmt_expr(hole, 0));
                        if let Some(spec) = spec {
                            body.push(':');
                            body.push_str(&fmt_format_spec(spec));
                        }
                        body.push('}');
                    }
                }
            }
            format!("\"{}\"", body)
        }
        Expr::Bool(b) => b.to_string(),
        Expr::Ident(s) => s.clone(),
        Expr::Old(inner) => {
            let inner_str = fmt_expr(inner, 0);
            wrap_if(prec > 11, &format!("old({})", inner_str))
        }
        Expr::Ok(Some(inner)) => {
            let inner_str = fmt_expr(inner, 0);
            wrap_if(prec > 11, &format!("ok({})", inner_str))
        }
        Expr::Ok(None) => "ok".to_string(),
        Expr::Err(Some(inner)) => {
            let inner_str = fmt_expr(inner, 0);
            wrap_if(prec > 11, &format!("err({})", inner_str))
        }
        Expr::Err(None) => "err".to_string(),
        Expr::Some(Some(inner)) => {
            let inner_str = fmt_expr(inner, 0);
            wrap_if(prec > 11, &format!("some({})", inner_str))
        }
        Expr::Some(None) => "some".to_string(),
        Expr::None => "none".to_string(),
        Expr::Null => "null".to_string(),
        Expr::Out(n) => format!("out {}", n),
        Expr::Unary(op, inner) => {
            let (prefix, child_prec) = match op {
                UnaryOp::Neg => ("-", 11),
                UnaryOp::Not => ("!", 11),
                UnaryOp::Bnot => ("~", 11),
            };
            let inner_str = fmt_expr(inner, child_prec);
            wrap_if(prec > 11, &format!("{}{}", prefix, inner_str))
        }
        Expr::Binary(op, l, r) => {
            let parent = op_prec(op);
            let l_str = fmt_expr(l, parent);
            let r_str = fmt_expr(r, parent + 1);
            wrap_if(prec > parent, &format!("{} {} {}", l_str, op_str(op), r_str))
        }
        Expr::Call(recv, args) => {
            let recv_str = fmt_expr(recv, 11);
            let args_str: Vec<_> = args.iter().map(|a| fmt_expr(a, 0)).collect();
            wrap_if(prec > 11, &format!("{}({})", recv_str, args_str.join(", ")))
        }
        Expr::Field(recv, name) => {
            let recv_str = fmt_expr(recv, 11);
            wrap_if(prec > 11, &format!("{}.{}", recv_str, name))
        }
        Expr::MethodCall(recv, name, args) => {
            let recv_str = fmt_expr(recv, 11);
            let args_str: Vec<_> = args.iter().map(|a| fmt_expr(a, 0)).collect();
            wrap_if(prec > 11, &format!("{}.{}({})", recv_str, name, args_str.join(", ")))
        }
        Expr::StructInit(name, fields) => {
            let fields_str: Vec<_> = fields
                .iter()
                .map(|(f, e)| format!("{}: {}", f, fmt_expr(e, 0)))
                .collect();
            wrap_if(prec > 11, &format!("{} {{ {} }}", name, fields_str.join(", ")))
        }
        Expr::List(exprs) => {
            let inner: Vec<_> = exprs.iter().map(|e| fmt_expr(e, 0)).collect();
            wrap_if(prec > 11, &format!("[{}]", inner.join(", ")))
        }
        Expr::Map(pairs) => {
            let inner: Vec<_> = pairs
                .iter()
                .map(|(k, v)| format!("{}: {}", fmt_expr(k, 0), fmt_expr(v, 0)))
                .collect();
            wrap_if(prec > 11, &format!("{{ {} }}", inner.join(", ")))
        }
        Expr::Index(recv, idx) => {
            let recv_str = fmt_expr(recv, 11);
            let idx_str = fmt_expr(idx, 0);
            wrap_if(prec > 11, &format!("{}[{}]", recv_str, idx_str))
        }
        Expr::Range(lo, hi) => {
            let lo_str = fmt_expr(lo, 1);
            let hi_str = fmt_expr(hi, 1);
            wrap_if(prec > 0, &format!("{}..{}", lo_str, hi_str))
        }
        Expr::Try(inner) => {
            let s = fmt_expr(inner, 11);
            wrap_if(prec > 11, &format!("{}?", s))
        }
        Expr::Spawn(inner) => {
            let s = fmt_expr(inner, 0);
            wrap_if(prec > 11, &format!("spawn {}", s))
        }
        Expr::Lambda(lam) => {
            let mut params = Vec::new();
            for p in &lam.params {
                let mut s = p.name.clone();
                if let Type::Named(n) = &p.ty {
                    if n != "Any" {
                        s = format!("{}: {}", p.name, fmt_type(&p.ty));
                    }
                } else {
                    s = format!("{}: {}", p.name, fmt_type(&p.ty));
                }
                params.push(s);
            }
            // A zero-param lambda must print as `| |`: `||` lexes as the
            // logical-or operator and would never re-parse.
            let inner = if params.is_empty() {
                String::from(" ")
            } else {
                params.join(", ")
            };
            let head = match &lam.ret_ty {
                Some(rt) => format!("|{}| -> {}", inner, fmt_type(rt)),
                None => format!("|{}|", inner),
            };
            match &lam.body {
                LambdaBody::Expr(e) => format!("{} {}", head, fmt_expr(e, 1)),
                LambdaBody::Block(stmts) => {
                    let mut w = Formatter { out: String::new(), indent: 1 };
                    w.fmt_stmts(stmts);
                    format!("{} {{\n{}}}", head, w.out)
                }
            }
        }
        Expr::Match(me) => {
            let arms: Vec<String> = me
                .arms
                .iter()
                .map(|arm| {
                    let pats: Vec<String> =
                        arm.all_patterns().map(|p| fmt_expr(p, 0)).collect();
                    let guard = arm
                        .guard
                        .as_ref()
                        .map(|g| format!(" if {}", fmt_expr(g, 0)))
                        .unwrap_or_default();
                    format!("{}{} => {}", pats.join(" | "), guard, fmt_expr(&arm.body, 0))
                })
                .collect();
            let body = if arms.is_empty() {
                String::from(" }")
            } else {
                format!(" {} }}", arms.join(", "))
            };
            wrap_if(prec > 11, &format!("match {} {{{}", fmt_expr(&me.value, 0), body))
        }
        Expr::TraitRef(inner, trait_name) => {
            let inner_str = fmt_expr(inner, 0);
            wrap_if(prec > 11, &format!("&{}({})", trait_name, inner_str))
        }
        Expr::Block(b) => fmt_block_stmts(&b.stmts),
        Expr::If(i) => {
            let mut w = Formatter { out: String::new(), indent: 1 };
            w.fmt_stmts(&i.then_body);
            let mut e = Formatter { out: String::new(), indent: 1 };
            e.fmt_stmts(&i.else_body);
            format!(
                "if {} {{\n{}}} else {{\n{}}}",
                fmt_expr(&i.condition, 0),
                w.out,
                e.out
            )
        }
        Expr::Region(r) => {
            let mut w = Formatter { out: String::new(), indent: 1 };
            w.fmt_stmts(&r.body);
            format!("region {{\n{}}}", w.out)
        }
    }
}

/// A statement block in value position, formatted at column 0.
fn fmt_block_stmts(stmts: &[Stmt]) -> String {
    let mut w = Formatter { out: String::new(), indent: 1 };
    w.fmt_stmts(stmts);
    format!("{{\n{}}}", w.out)
}

fn escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\0' => out.push_str("\\0"),
            // Unescaped braces now start/end interpolation, so literal text
            // must escape them to round-trip.
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            c => out.push(c),
        }
    }
    out
}
