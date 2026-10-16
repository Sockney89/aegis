// Library surface for external harnesses (cargo-fuzz): the frontend
// (lexer -> parser -> semantic) and the wire codec, without the LLVM backend.
// The `compiler` binary keeps its own module copies; this target exists so
// fuzz/ can depend on the crate as a library.

pub mod ast;
pub mod lexer;
pub mod monomorphize;
pub mod parser;
pub mod semantic;
pub mod symbols;
pub mod token;
pub mod wire;
