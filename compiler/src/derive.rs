//! `@derive(JsonCodec, CsvCodec)` expansion.
//!
//! For every struct carrying derive tags, the corresponding trait impl is
//! synthesized by generating ordinary Aegis source and parsing it back into
//! the program. The generated code gets its own NodeId generator, exactly
//! like a separately parsed file (NodeIds are only unique per source file).
//! Runs after parsing and before semantic analysis.

use crate::ast::{Item, Program, StructDef, Type};
use crate::lexer::Lexer;
use crate::parser::Parser;

pub fn expand_derives(program: &mut Program) -> Result<(), String> {
    let mut generated: Vec<Item> = Vec::new();
    for item in &program.items {
        let Item::Struct(s) = item else { continue };
        if s.derives.is_empty() {
            continue;
        }
        if !s.ty_params.is_empty() {
            return Err(format!(
                "@derive on generic struct '{}' is not supported",
                s.name
            ));
        }
        let src = derive_source(s)?;
        let mut lexer = Lexer::new(&src);
        let tokens = lexer
            .tokenize()
            .map_err(|e| format!("derive for '{}': {}", s.name, e.message))?;
        let mut parser = Parser::new(tokens);
        let sub = parser
            .parse_program()
            .map_err(|e| format!("derive for '{}': {}", s.name, e.message))?;
        for it in sub.items {
            if matches!(it, Item::Impl(_)) {
                generated.push(it);
            }
        }
    }
    program.items.extend(generated);
    Ok(())
}

fn derive_source(s: &StructDef) -> Result<String, String> {
    let mut out = String::new();
    for d in &s.derives {
        match d.as_str() {
            "JsonCodec" => out.push_str(&json_impl(s)?),
            "CsvCodec" => out.push_str(&csv_impl(s)?),
            other => {
                return Err(format!(
                    "unknown derive '{}' on struct '{}' (supported: JsonCodec, CsvCodec)",
                    other, s.name
                ))
            }
        }
    }
    Ok(out)
}

/// The scalar type name of a field, or an error naming the unsupported type.
fn scalar_name(s: &StructDef, f_ty: &Type) -> Result<String, String> {
    if let Type::Named(n) = f_ty {
        match n.as_str() {
            "Int" => return Ok(String::from("Int")),
            "Float" => return Ok(String::from("Float")),
            "Bool" => return Ok(String::from("Bool")),
            "Str" | "String" => return Ok(String::from("Str")),
            other => {
                return Err(format!(
                    "@derive on struct '{}' does not support field type '{}' yet (scalars only)",
                    s.name, other
                ))
            }
        }
    }
    Err(format!(
        "@derive on struct '{}' does not support field type {:?} yet (scalars only)",
        s.name, f_ty
    ))
}

fn json_impl(s: &StructDef) -> Result<String, String> {
    let mut enc: Vec<String> = Vec::new();
    let mut dec: Vec<String> = Vec::new();
    for f in &s.fields {
        let ty = scalar_name(s, &f.ty)?;
        let name = &f.name;
        match ty.as_str() {
            "Int" => {
                enc.push(format!("\"{}\": Json::Int(self.{})", name, name));
                dec.push(format!("{}: jp.req_int(j, \"{}\")?", name, name));
            }
            "Float" => {
                enc.push(format!("\"{}\": Json::Num(self.{})", name, name));
                dec.push(format!("{}: jp.req_float(j, \"{}\")?", name, name));
            }
            "Bool" => {
                enc.push(format!("\"{}\": Json::Bool(self.{})", name, name));
                dec.push(format!("{}: jp.req_bool(j, \"{}\")?", name, name));
            }
            _ => {
                enc.push(format!("\"{}\": Json::Str(self.{})", name, name));
                dec.push(format!("{}: jp.req_str(j, \"{}\")?", name, name));
            }
        }
    }
    Ok(format!(
        "impl JsonCodec for {name} {{\n    fn to_json(self) -> Json {{\n        return Json::Obj({{ {enc} }})\n    }}\n    fn from_json(self, j: Json) -> Result[{name}, Str] {{\n        let jp = JsonParser {{}}\n        return ok({name} {{ {dec} }})\n    }}\n}}\n",
        name = s.name,
        enc = enc.join(", "),
        dec = dec.join(", ")
    ))
}

fn csv_impl(s: &StructDef) -> Result<String, String> {
    let mut enc: Vec<String> = Vec::new();
    let mut dec: Vec<String> = Vec::new();
    let mut i = 0;
    for f in &s.fields {
        let ty = scalar_name(s, &f.ty)?;
        let name = &f.name;
        match ty.as_str() {
            "Int" => {
                enc.push(format!("str(self.{})", name));
                dec.push(format!("{}: csv.col_int(row, {})?", name, i));
            }
            "Float" => {
                enc.push(format!("str(self.{})", name));
                dec.push(format!("{}: csv.col_float(row, {})?", name, i));
            }
            "Str" => {
                enc.push(format!("self.{}", name));
                dec.push(format!("{}: csv.col(row, {})", name, i));
            }
            _ => {
                return Err(format!(
                    "@derive(CsvCodec) on struct '{}' does not support Bool field '{}' (Int, Float, Str only)",
                    s.name, name
                ))
            }
        }
        i += 1;
    }
    Ok(format!(
        "impl CsvCodec for {name} {{\n    fn to_row(self) -> List[Str] {{\n        return [{enc}]\n    }}\n    fn from_row(self, row: List[Str]) -> Result[{name}, Str] {{\n        let csv = Csv {{}}\n        return ok({name} {{ {dec} }})\n    }}\n}}\n",
        name = s.name,
        enc = enc.join(", "),
        dec = dec.join(", ")
    ))
}
