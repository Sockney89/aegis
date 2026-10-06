//! L5: Optional static contract verification.
//!
//! This module implements a lightweight constraint-based verifier for
//! `requires` and `ensures` clauses. It attempts to prove that:
//! 1. `requires` clauses are satisfiable (not trivially false)
//! 2. `ensures` clauses hold given the method body (simplified)
//!
//! The verifier uses a simple abstract domain for integer arithmetic and
//! boolean logic. It does not attempt full SMT solving but handles common
//! patterns like bounds checking, simple arithmetic, and boolean combinations.

use crate::ast::*;
use crate::semantic::Analyzer;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct VerifyDiag {
    pub category: &'static str,
    pub message: String,
    pub line: usize,
    pub col: usize,
}

impl VerifyDiag {
    fn new(category: &'static str, message: impl Into<String>, line: usize, col: usize) -> Self {
        Self {
            category,
            message: message.into(),
            line,
            col,
        }
    }
}

/// Abstract value domain for verification
#[derive(Debug, Clone, PartialEq)]
enum AbsValue {
    /// Unknown value
    Top,
    /// Concrete integer
    Int(i64),
    /// Integer in range [lo, hi]
    Range(i64, i64),
    /// Boolean value
    Bool(bool),
    /// String value (opaque)
    Str,
}

impl AbsValue {
    fn is_definitely_false(&self) -> bool {
        matches!(self, AbsValue::Bool(false))
    }
}

/// Verification context tracks variable bindings
struct VerifyContext {
    vars: HashMap<String, AbsValue>,
}

impl VerifyContext {
    fn new() -> Self {
        Self {
            vars: HashMap::new(),
        }
    }

    fn set(&mut self, name: &str, val: AbsValue) {
        self.vars.insert(name.to_string(), val);
    }

    fn get(&self, name: &str) -> AbsValue {
        self.vars.get(name).cloned().unwrap_or(AbsValue::Top)
    }
}

/// The verifier
pub struct Verifier<'a> {
    #[allow(dead_code)]
    analyzer: &'a Analyzer,
    diagnostics: Vec<VerifyDiag>,
}

impl<'a> Verifier<'a> {
    pub fn new(analyzer: &'a Analyzer) -> Self {
        Self {
            analyzer,
            diagnostics: Vec::new(),
        }
    }

    pub fn verify_program(&mut self, program: &Program) {
        for item in &program.items {
            if let Item::Impl(im) = item {
                for method in &im.methods {
                    self.verify_method(&im.target, method);
                }
            }
        }
    }

    fn verify_method(&mut self, struct_name: &str, method: &Method) {
        // Check requires clause satisfiability
        if let Some(req) = &method.requires {
            let mut ctx = VerifyContext::new();
            // Bind self to the struct type
            ctx.set("self", AbsValue::Top);
            // Bind parameters
            for param in &method.params {
                if param.name != "self" {
                    ctx.set(&param.name, self.type_to_abs(&param.ty));
                }
            }

            let req_val = self.eval_expr(req, &ctx);
            if req_val.is_definitely_false() {
                self.diagnostics.push(VerifyDiag::new(
                    "verify",
                    format!(
                        "{}.{}: requires clause is unsatisfiable (always false)",
                        struct_name, method.name
                    ),
                    method.line,
                    method.col,
                ));
            }
            // Also check for obvious contradictions in boolean combinations
            if self.has_contradiction(req) {
                self.diagnostics.push(VerifyDiag::new(
                    "verify",
                    format!(
                        "{}.{}: requires clause contains contradictory conditions",
                        struct_name, method.name
                    ),
                    method.line,
                    method.col,
                ));
            }
        }

        // Check ensures clause (simplified: just check it's not trivially false)
        if let Some(ens) = &method.ensures {
            let mut ctx = VerifyContext::new();
            ctx.set("self", AbsValue::Top);
            for param in &method.params {
                if param.name != "self" {
                    ctx.set(&param.name, self.type_to_abs(&param.ty));
                }
            }

            let ens_val = self.eval_expr(ens, &ctx);
            if ens_val.is_definitely_false() {
                self.diagnostics.push(VerifyDiag::new(
                    "verify",
                    format!(
                        "{}.{}: ensures clause is unsatisfiable (always false)",
                        struct_name, method.name
                    ),
                    method.line,
                    method.col,
                ));
            }
        }
    }

    /// Check for obvious contradictions like x < 0 && x >= 0
    fn has_contradiction(&self, expr: &Expr) -> bool {
        if let Expr::Binary(BinaryOp::And, left, right) = expr {
            // Check if left and right are contradictory
            if self.are_contradictory(left, right) || self.are_contradictory(right, left) {
                return true;
            }
            // Recursively check subexpressions
            if self.has_contradiction(left) || self.has_contradiction(right) {
                return true;
            }
        }
        false
    }

    /// Check if two expressions are contradictory (e.g., x < 0 and x >= 0)
    fn are_contradictory(&self, a: &Expr, b: &Expr) -> bool {
        // Check for patterns like: x < C and x >= C (or similar)
        if let (Expr::Binary(op_a, left_a, right_a), Expr::Binary(op_b, left_b, right_b)) = (a, b) {
            // Check if they reference the same variable
            if left_a == left_b {
                // Check for contradictory comparisons
                if let (Expr::Int(va), Expr::Int(vb)) = (&**right_a, &**right_b) {
                    match (op_a, op_b) {
                        // x < C and x >= C
                        (BinaryOp::Lt, BinaryOp::Gte) if va == vb => return true,
                        (BinaryOp::Gte, BinaryOp::Lt) if va == vb => return true,
                        // x <= C and x > C
                        (BinaryOp::Lte, BinaryOp::Gt) if va == vb => return true,
                        (BinaryOp::Gt, BinaryOp::Lte) if va == vb => return true,
                        // x < C and x > C (where C values make it impossible)
                        (BinaryOp::Lt, BinaryOp::Gt) if *va <= *vb => return true,
                        (BinaryOp::Gt, BinaryOp::Lt) if *va <= *vb => return true,
                        _ => {}
                    }
                }
            }
        }
        false
    }

    fn type_to_abs(&self, ty: &Type) -> AbsValue {
        match ty {
            Type::Named(n) => match n.as_str() {
                "Int" => AbsValue::Range(i64::MIN, i64::MAX),
                "Float" => AbsValue::Top,
                "Bool" => AbsValue::Bool(true), // Unknown bool
                "String" | "Str" => AbsValue::Str,
                "i8" => AbsValue::Range(i8::MIN as i64, i8::MAX as i64),
                "i16" => AbsValue::Range(i16::MIN as i64, i16::MAX as i64),
                "i32" => AbsValue::Range(i32::MIN as i64, i32::MAX as i64),
                "u8" => AbsValue::Range(0, u8::MAX as i64),
                "u16" => AbsValue::Range(0, u16::MAX as i64),
                "u32" => AbsValue::Range(0, u32::MAX as i64),
                "u64" => AbsValue::Range(0, i64::MAX),
                "f32" => AbsValue::Top,
                _ => AbsValue::Top,
            },
            _ => AbsValue::Top,
        }
    }

    fn eval_expr(&self, expr: &Expr, ctx: &VerifyContext) -> AbsValue {
        match expr {
            Expr::Int(n) => AbsValue::Int(*n),
            Expr::Float(_) => AbsValue::Top,
            Expr::Str(_) => AbsValue::Str,
            Expr::Bool(b) => AbsValue::Bool(*b),
            Expr::Ident(name) => ctx.get(name),
            Expr::Field(_base, _field) => {
                // For self.field, we don't track field values precisely
                AbsValue::Top
            }
            Expr::Binary(op, left, right) => {
                let lv = self.eval_expr(left, ctx);
                let rv = self.eval_expr(right, ctx);
                self.eval_binary(*op, &lv, &rv)
            }
            Expr::Unary(op, operand) => {
                let v = self.eval_expr(operand, ctx);
                self.eval_unary(*op, &v)
            }
            Expr::Old(inner) => {
                // old(expr) - evaluate the inner expression
                self.eval_expr(inner, ctx)
            }
            _ => AbsValue::Top,
        }
    }

    fn eval_binary(&self, op: BinaryOp, lv: &AbsValue, rv: &AbsValue) -> AbsValue {
        match (lv, rv) {
            (AbsValue::Int(l), AbsValue::Int(r)) => {
                match op {
                    BinaryOp::Add => AbsValue::Int(l.wrapping_add(*r)),
                    BinaryOp::Sub => AbsValue::Int(l.wrapping_sub(*r)),
                    BinaryOp::Mul => AbsValue::Int(l.wrapping_mul(*r)),
                    BinaryOp::Div => {
                        if *r == 0 {
                            AbsValue::Top // Division by zero
                        } else {
                            AbsValue::Int(l / r)
                        }
                    }
                    BinaryOp::Mod => {
                        if *r == 0 {
                            AbsValue::Top
                        } else {
                            AbsValue::Int(l % r)
                        }
                    }
                    BinaryOp::Band => AbsValue::Int(l & r),
                    BinaryOp::Bor => AbsValue::Int(l | r),
                    BinaryOp::Bxor => AbsValue::Int(l ^ r),
                    BinaryOp::Shl => {
                        if *r < 0 || *r >= 64 {
                            AbsValue::Top
                        } else {
                            AbsValue::Int(l.wrapping_shl(*r as u32))
                        }
                    }
                    BinaryOp::Shr => {
                        if *r < 0 || *r >= 64 {
                            AbsValue::Top
                        } else {
                            AbsValue::Int(l.wrapping_shr(*r as u32))
                        }
                    }
                    BinaryOp::Eq => AbsValue::Bool(l == r),
                    BinaryOp::Ne => AbsValue::Bool(l != r),
                    BinaryOp::Lt => AbsValue::Bool(l < r),
                    BinaryOp::Lte => AbsValue::Bool(l <= r),
                    BinaryOp::Gt => AbsValue::Bool(l > r),
                    BinaryOp::Gte => AbsValue::Bool(l >= r),
                    BinaryOp::And | BinaryOp::Or => {
                        // Boolean ops on integers - treat as error
                        AbsValue::Top
                    }
                }
            }
            (AbsValue::Bool(l), AbsValue::Bool(r)) => {
                match op {
                    BinaryOp::And => AbsValue::Bool(*l && *r),
                    BinaryOp::Or => AbsValue::Bool(*l || *r),
                    BinaryOp::Eq => AbsValue::Bool(l == r),
                    BinaryOp::Ne => AbsValue::Bool(l != r),
                    _ => AbsValue::Top,
                }
            }
            (AbsValue::Range(llo, lhi), AbsValue::Int(r)) => {
                match op {
                    BinaryOp::Lt => {
                        if lhi < r {
                            AbsValue::Bool(true)
                        } else if llo >= r {
                            AbsValue::Bool(false)
                        } else {
                            AbsValue::Top
                        }
                    }
                    BinaryOp::Lte => {
                        if lhi <= r {
                            AbsValue::Bool(true)
                        } else if llo > r {
                            AbsValue::Bool(false)
                        } else {
                            AbsValue::Top
                        }
                    }
                    BinaryOp::Gt => {
                        if llo > r {
                            AbsValue::Bool(true)
                        } else if lhi <= r {
                            AbsValue::Bool(false)
                        } else {
                            AbsValue::Top
                        }
                    }
                    BinaryOp::Gte => {
                        if llo >= r {
                            AbsValue::Bool(true)
                        } else if lhi < r {
                            AbsValue::Bool(false)
                        } else {
                            AbsValue::Top
                        }
                    }
                    _ => AbsValue::Top,
                }
            }
            _ => AbsValue::Top,
        }
    }

    fn eval_unary(&self, op: UnaryOp, v: &AbsValue) -> AbsValue {
        match (op, v) {
            (UnaryOp::Neg, AbsValue::Int(n)) => AbsValue::Int(-n),
            (UnaryOp::Not, AbsValue::Bool(b)) => AbsValue::Bool(!b),
            (UnaryOp::Bnot, AbsValue::Int(n)) => AbsValue::Int(!n),
            _ => AbsValue::Top,
        }
    }

    pub fn diagnostics(&self) -> &[VerifyDiag] {
        &self.diagnostics
    }
}
