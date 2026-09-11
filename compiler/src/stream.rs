//! S5: the streaming compiler state machine (SUSPENDED -> EOS).
//!
//! A `StreamCompiler` holds the accumulated top-level items, the live symbol
//! table, and the *missing-implementation list*: every symbol reference that
//! has not yet been satisfied as items arrive. Mid-stream an unresolved
//! reference is a non-fatal warning; at end-of-source (`eos`) any that remain
//! are promoted to hard errors and gate the compile.
//!
//! `freeze()`/`resume()` implement the SUSPENDED state freeze: the whole state
//! (items + symbols + missing list) can be snapshotted as JSON. This is what the
//! future daemon (S6) persists between edits, and what lets a materializer know
//! exactly which implementations are still missing.

use crate::ast::{Item, NodeId, Program};
use crate::symbols::{collect_refs, SymRef, SymbolTable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[allow(dead_code)]
pub const SUSPEND_SCHEMA: u32 = 1;

/// One unsatisfied symbol reference — an entry in the missing-implementation
/// list. `refs` counts how many live references share this symbol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissingImpl {
    pub kind: String,
    pub symbol: String,
    pub refs: u32,
    pub reference: SymRef,
    pub line: usize,
    pub col: usize,
    pub node: Option<NodeId>,
}

impl MissingImpl {
    /// Dedup key for the missing-implementation list.
    pub fn key(&self) -> (String, String) {
        (self.kind.clone(), self.symbol.clone())
    }

    /// Mid-stream (SUSPENDED) message: the symbol may still be on its way.
    pub fn warning_message(&self) -> String {
        format!(
            "{} '{}' is referenced but not yet defined ({} reference{})",
            self.kind,
            self.symbol,
            self.refs,
            if self.refs == 1 { "" } else { "s" }
        )
    }

    /// End-of-source message: the reference can no longer be satisfied.
    pub fn error_message(&self) -> String {
        format!(
            "unresolved {} '{}' at end-of-source (referenced but never defined, {} reference{})",
            self.kind,
            self.symbol,
            self.refs,
            if self.refs == 1 { "" } else { "s" }
        )
    }
}

/// The serializable SUSPENDED state freeze.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamSnapshot {
    pub schema: u32,
    pub phase: String, // "SUSPENDED" while live, "EOS" once closed
    pub items: Vec<Item>,
    pub symbols: SymbolTable,
    pub missing: Vec<MissingImpl>,
    pub checks: u64,
}

/// The live streaming compile state.
#[derive(Debug)]
pub struct StreamCompiler {
    items: Vec<Item>,
    symbols: SymbolTable,
    missing: BTreeMap<(String, String), MissingImpl>,
    checks: u64,
    eos: bool,
}

impl StreamCompiler {
    pub fn new() -> Self {
        StreamCompiler { items: Vec::new(), symbols: SymbolTable::default(), missing: BTreeMap::new(), checks: 0, eos: false }
    }

    /// Ingests one top-level item: registers its definitions, then re-checks
    /// previously-unresolved references against the grown table before adding
    /// the fresh item's own references. Returns the number of items seen.
    pub fn ingest(&mut self, item: &Item) -> usize {
        if self.eos {
            return self.items.len();
        }
        self.items.push(item.clone());
        self.symbols.register_item(item);

        // Definitions may satisfy earlier references.
        let satisfied: Vec<(String, String)> = self
            .missing
            .values()
            .filter(|m| self.symbols.resolves(&m.reference))
            .map(|m| m.key())
            .collect();
        for k in satisfied {
            self.missing.remove(&k);
        }

        for site in collect_refs(item) {
            self.checks += 1;
            if self.symbols.resolves(&site.reference) {
                continue;
            }
            let (kind, symbol) = site.reference.key();
            self.missing
                .entry((kind.clone(), symbol.clone()))
                .or_insert(MissingImpl {
                    kind,
                    symbol,
                    refs: 0,
                    reference: site.reference,
                    line: site.line,
                    col: site.col,
                    node: site.node,
                })
                .refs += 1;
        }
        self.items.len()
    }

    /// Number of accumulated top-level items.
    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Total symbol references examined so far (the streaming `checks` stat).
    pub fn checks(&self) -> u64 {
        self.checks
    }

    /// True until an end-of-source marker has closed the stream.
    #[allow(dead_code)]
    pub fn is_suspended(&self) -> bool {
        !self.eos
    }

    /// The current missing-implementation list (sorted by symbol).
    pub fn missing_list(&self) -> Vec<MissingImpl> {
        self.missing.values().cloned().collect()
    }

    /// SUSPENDED state freeze: an immutable snapshot of everything needed to
    #[allow(dead_code)]
    /// resume later (also serializable for the C-WAL / daemon).
    pub fn freeze(&self) -> StreamSnapshot {
        StreamSnapshot {
            schema: SUSPEND_SCHEMA,
            phase: if self.eos { "EOS".to_string() } else { "SUSPENDED".to_string() },
            items: self.items.clone(),
            symbols: self.symbols.clone(),
            missing: self.missing.values().cloned().collect(),
            checks: self.checks,
        }
    }

    /// Rebuilds live state from a frozen snapshot.
    #[allow(dead_code)]
    pub fn resume(snapshot: StreamSnapshot) -> Result<Self, String> {
        if snapshot.schema != SUSPEND_SCHEMA {
            return Err(format!("stream: unsupported suspend schema {}", snapshot.schema));
        }
        let missing = snapshot
            .missing
            .into_iter()
            .map(|m| (m.key(), m))
            .collect();
        Ok(StreamCompiler {
            items: snapshot.items,
            symbols: snapshot.symbols,
            missing,
            checks: snapshot.checks,
            eos: snapshot.phase == "EOS",
        })
    }

    /// End of source. Promotes any remaining unresolved references to fatal;
    /// on success returns the complete accumulated program for full analysis.
    pub fn eos(&mut self) -> Result<Program, Vec<MissingImpl>> {
        if self.eos {
            let items = self.items.clone();
            return Ok(Program { items });
        }
        self.eos = true;
        let remaining: Vec<MissingImpl> = self.missing.values().cloned().collect();
        if remaining.is_empty() {
            Ok(Program { items: std::mem::take(&mut self.items) })
        } else {
            // The EoS gate failed: stay live so the client can stream a fix
            // and re-EoS (the S6 repair loop).
            self.eos = false;
            Err(remaining)
        }
    }
}

impl Default for StreamCompiler {
    fn default() -> Self {
        Self::new()
    }
}