//! S3: JSON AST wire schema.
//!
//! One wire chunk = schema version + one top-level `Item` (the parser already
//! assigns NodeIds during construction). Consumers on the streaming side (S6)
//! emit one chunk per line so a stream is a JSON-lines document.
//!
//! `item: null` is the end-of-source (EoS) marker: a chunk that carries no
//! item. Streams close with it; aegis-mat materializes when it arrives
//! (S5 EoS-gated materialization), and `compiler --stream` runs the full
//! semantic + codegen pipeline at that point.

use crate::ast::{Item, Program};
use serde::{Deserialize, Serialize};

/// Bump whenever the serialized shape of the AST changes.
/// v2 added the I8 `ExportFn` item variant.
/// v3 added the I2 `Type::Handle` and `Expr::Null` variants.
/// v5 added the R-5.2 `Stmt::Region` variant.
/// v6 added the M1 `Expr::Match` variant.
/// v7 added the `Expr::Block`, `Expr::If` and `Expr::Region` variants.
/// v8 added the `@derive` tags on `StructDef`.
pub const SCHEMA_VERSION: u32 = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireChunk {
    pub schema: u32,
    pub item: Option<Item>,
}

/// Encodes one top-level item as a canonical single-line JSON chunk.
pub fn encode(item: &Item) -> Result<String, String> {
    let chunk = WireChunk { schema: SCHEMA_VERSION, item: Some(item.clone()) };
    serde_json::to_string(&chunk).map_err(|e| format!("wire: encode: {}", e))
}

/// Encodes the end-of-source marker chunk (`{"schema":N,"item":null}`).
#[allow(dead_code)]
pub fn encode_eos() -> Result<String, String> {
    let chunk = WireChunk { schema: SCHEMA_VERSION, item: None };
    serde_json::to_string(&chunk).map_err(|e| format!("wire: encode eos: {}", e))
}

/// Decodes one chunk, returning the schema version alongside the item
/// (`None` for the EoS marker).
#[allow(dead_code)]
pub fn decode(s: &str) -> Result<(u32, Option<Item>), String> {
    let chunk: WireChunk =
        serde_json::from_str(s).map_err(|e| format!("wire: decode: {}", e))?;
    Ok((chunk.schema, chunk.item))
}

/// Encodes an entire `Program` as one chunk per top-level item.
#[allow(dead_code)]
pub fn encode_program(p: &Program) -> Result<Vec<String>, String> {
    p.items.iter().map(encode).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::*;

    fn item() -> Item {
        Item::Struct(StructDef {
            name: "Acct".to_string(),
            ty_params: vec![],
            fields: vec![
                Field { name: "owner".to_string(), ty: Type::Named("String".to_string()), mutable: false, visibility: Visibility::Public },
                Field { name: "balance".to_string(), ty: Type::Named("Int".to_string()), mutable: true, visibility: Visibility::Private },
            ],
            line: 3,
            col: 1,
            visibility: Visibility::Public,
            is_actor: false,
            repr_c: false,
            derives: vec![],
        })
    }

    #[test]
    fn encode_decode_roundtrip_is_identity_json() {
        let item = item();
        let text = encode(&item).expect("encode");
        let (ver, decoded) = decode(&text).expect("decode");
        assert_eq!(ver, SCHEMA_VERSION);
        let Some(decoded) = decoded else {
            panic!("item chunk must not decode as EoS");
        };
        let text2 = encode(&decoded).expect("re-encode");
        assert_eq!(text, text2, "decode(encode(x)) must re-encode identically");
    }

    #[test]
    fn chunk_carries_schema_and_external_item_shape() {
        let text = encode(&item()).expect("encode");
        let prefix = format!("{{\"schema\":{},\"item\":{{\"Struct\":", SCHEMA_VERSION);
        assert!(text.starts_with(&prefix), "{}", text);
    }

    #[test]
    fn handle_type_and_null_survive_the_wire() {
        let f = ExternFnDef {
            name: "open_db".to_string(),
            params: vec![Param {
                name: "p".to_string(),
                ty: Type::Handle("Db".to_string()),
                is_mut: false,
                is_out: true,
            }],
            ret_ty: Some(Type::Handle("Db".to_string())),
            line: 1,
            col: 1,
        };
        let text = encode(&Item::ExternFn(f)).expect("encode");
        assert!(text.contains("\"Handle\":\"Db\""), "{}", text);
        assert!(text.contains("\"is_out\":true"), "{}", text);
        let (ver, decoded) = decode(&text).expect("decode");
        assert_eq!(ver, SCHEMA_VERSION);
        assert_eq!(encode(&decoded.expect("item")).expect("re-encode"), text);
    }

    #[test]
    fn eos_marker_roundtrips_as_null_item() {
        let text = encode_eos().expect("encode eos");
        assert_eq!(text, format!("{{\"schema\":{},\"item\":null}}", SCHEMA_VERSION));
        let (ver, item) = decode(&text).expect("decode eos");
        assert_eq!(ver, SCHEMA_VERSION);
        assert!(item.is_none(), "EoS chunk must carry no item");
    }

    #[test]
    fn decode_rejects_garbage() {
        assert!(decode("not json").is_err());
        assert!(decode("{\"schema\":5,\"item\":{\"NoSuchKind\":null}}").is_err());
        // `item` missing decodes leniently to the EoS marker (serde Option)
        let (ver, item) = decode(&format!("{{\"schema\":{}}}", SCHEMA_VERSION))
            .expect("lenient eos");
        assert_eq!(ver, SCHEMA_VERSION);
        assert!(item.is_none());
    }

    #[test]
    fn match_expression_survives_the_wire() {
        let e = Expr::Match(Box::new(MatchExpr {
            id: NodeId(0),
            value: Expr::Int(1),
            arms: vec![MatchExprArm {
                pattern: Expr::Ident("_".to_string()),
                or_patterns: vec![],
                guard: None,
                body: Expr::Int(2),
            }],
            line: 1,
            col: 1,
        }));
        let text = serde_json::to_string(&e).expect("encode");
        let back: Expr = serde_json::from_str(&text).expect("decode");
        assert_eq!(e, back);
    }
}