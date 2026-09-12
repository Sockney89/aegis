# Aegis Documentation

> Aegis is a contract-aware, event-driven systems language. It keeps the
> grammar tiny to fit comfortably in LLM context windows, keeps memory
> stack-by-default with implicit ARC escape, makes errors values, makes states
> and contracts first-class, and expresses concurrency as the actor model.

## Location

The Markdown below is the single source of truth for Aegis documentation.
It renders as the human-readable mdBook site and is exported as the
machine-readable `llms.txt` / `llms-full.txt` for AI agents.

- Local book: `mdbook build docs`, then open `docs/book/index.html`
- Online: GitHub-hosted sources under `docs/src/`
- Generated corpora: `llms.txt` and `llms-full.txt` in the repo root,
  produced by `tools/gen-llms-txt.ps1`

## Contents

All content lives under `docs/src/`. The book is assembled by
`docs/src/SUMMARY.md`; the AI corpus by `tools/gen-llms-txt.ps1`.

- `docs/src/introduction.md` - what Aegis is and why
- `docs/src/quickstart.md` - build the compiler, run your first program
- `docs/src/language/` - grammar, types, control flow, contracts, events
- `docs/src/stdlib/` - the compiler-builtin standard library surface
- `docs/src/internals/` - compiler architecture notes
- `docs/src/roadmap.md` - where the language is going