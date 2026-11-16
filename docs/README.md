# Aegis internal documentation (private)

This tree is for contributors and is never published. It holds compiler
internals and planning notes that describe the private source layout.

- `docs/src/internals/` - pipeline, targets, runtime ABI, streaming daemon, MCP server internals
- `docs/src/backend-http-roadmap.md` - backend HTTP plan
- `docs/src/internals/post-0.4-roadmap.md` - detailed implementation program for the nine post-0.4 workstreams
- `docs/src/internals/formalization-roadmap.md` - optional formal language, CoreIR, proof, and FFI research track
- `docs/src/internals/agent-executable-reliability-roadmap.md` - build, runtime, packaging, and agent verification reliability program

The user-facing documentation lives in `public-docs/` and is the only tree that
ships to the public site (`Sockney89/aegis-dist`), into the release archives,
and into the generated `llms.txt` / `llms-full.txt` corpora.

Do not add content here that a user needs to install or use Aegis. Put that in
`public-docs/src/` instead.
