//! S3: JSON AST wire schema.
//!
//! One wire chunk = schema version + one top-level `Item` (the parser already
//! assigns NodeIds during construction). Consumers on the streaming side (S6)
//! emit one chunk per line so a stream is a JSON-lines document.

use crate::ast::{Item, Program};
use serde::{Deserialize, Serialize};

/// Bump whenever the serialized shape of the AST changes.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireChunk {
    pub schema: u32,
    pub item: Item,
}

/// Encodes one top-level item as a canonical single-line JSON chunk.
pub fn encode(item: &Item) -> Result<String, String> {
    let chunk = WireChunk { schema: SCHEMA_VERSION, item: item.clone() };
    serde_json::to_string(&chunk).map_err(|e| format!("wire: encode: {}", e))
}

/// Decodes one chunk, returning the schema version alongside the item.
/// (Used by the streaming consumer in S6; only unit tests exercise it today.)
#[allow(dead_code)]
pub fn decode(s: &str) -> Result<(u32, Item), String> {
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
            fields: vec![
                Field { name: "owner".to_string(), ty: Type::Named("String".to_string()), mutable: false },
                Field { name: "balance".to_string(), ty: Type::Named("Int".to_string()), mutable: true },
            ],
            line: 3,
            col: 1,
        })
    }

    #[test]
    fn encode_decode_roundtrip_is_identity_json() {
        let item = item();
        let text = encode(&item).expect("encode");
        let (ver, decoded) = decode(&text).expect("decode");
        assert_eq!(ver, SCHEMA_VERSION);
        let text2 = encode(&decoded).expect("re-encode");
        assert_eq!(text, text2, "decode(encode(x)) must re-encode identically");
    }

    #[test]
    fn chunk_carries_schema_and_external_item_shape() {
        let text = encode(&item()).expect("encode");
        assert!(text.starts_with("{\"schema\":1,\"item\":{\"Struct\":"), "{}", text);
    }

    #[test]
    fn decode_rejects_garbage() {
        assert!(decode("not json").is_err());
        assert!(decode("{\"schema\":1}").is_err());
        assert!(decode("{\"schema\":1,\"item\":{\"NoSuchKind\":null}}").is_err());
    }
}