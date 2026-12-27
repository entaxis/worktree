# worktree

Read `../org/docs/rules/agent-rules.md` before you work: org's rules book (`org/.model/rules.spec`)
binds every session and sub-agent (`adr-0206`). This file is an orientation map only.

One safe lifecycle for Git worktrees: placement, leases, recovery proof and cleanup
(`entaxis/worktree`, public, `adr-0004`).

## Layout

| Path | What |
|---|---|
| `crates/` | `b10x-worktree` library and `worktree` CLI binary (`worktree-cli`) |
| `docs/` | Design, operation documents and `docs/agent-reference.md` |
| `changes/` | Release change entries |

## Docs

- `docs/agent-reference.md` — full boundary, invariants, gate, forge and release completion reference.

## Commands

Run compilation and tests through `slot` (never `slot --local`):

- `slot task check` — repository gate.
