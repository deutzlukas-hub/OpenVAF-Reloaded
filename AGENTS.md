# Repository notes for OpenCode

## Coding conventions

- Before changing code, inspect the surrounding implementation and comparable code paths. Keep changes aligned with existing architecture, module responsibilities, and local conventions.
- Name variables using the terminology and naming patterns of the surrounding code. Make their role and meaning clear at the point of use.
- Split work into small, independently verifiable commits, each with one coherent purpose and the smallest diff that satisfies it. Keep unrelated refactors and formatting changes separate, and include the tests needed to verify each change in the same commit. Create commits when authorized by the user.
- Add concise inline comments beside non-obvious logic, explaining the reasoning, dependency, or invariant. Connect the explanation to the relevant design decision or Verilog-AMS LRM rule where applicable; cite the design document or LRM version and section when verified. Prefer explanations of why the logic is needed over restating the code.
- Before finishing, check each changed code path for architectural consistency, conventional names, and comments that accurately explain the relevant design or language semantics.

## Worktree handoff

The source worktree containing the local tests and fixtures is `/home/amoghasiddhi/git/OpenVAF-Reloaded`. Use this absolute path as the copy source when setting up another worktree; preserve repo-relative paths in the destination.

When setting up a worktree for agent work:

1. Copy `AGENTS.md` and `docs/agents/` from the source worktree if they are missing. Git only checks out tracked files from the destination branch.
2. Copy the active PRD, its deltas, and any linked PRDs or `.opencode/context/` files the task relies on. Preserve repo-relative paths so links still resolve. For paramset frontend diagnostics, copy the four Markdown files directly under `.opencode/prd/`; the `archive/` directory is historical.
3. Copy task-relevant local tests and their supporting fixtures and harnesses from the source worktree, including untracked and explicitly ignored files. Inventory these with `git ls-files --others --exclude-standard` and `git ls-files --others --ignored --exclude-standard` scoped to the relevant test directories; inspect `.git/info/exclude` for local test exclusions. For paramset work, include the local OSDI checks under `openvaf/osdi/tests/` and the public-entry-point checks in `openvaf/openvaf/tests/local_paramset_export.rs`, together with their dependencies. Preserve repo-relative paths and existing destination edits; resolve conflicting files explicitly rather than overwriting them. Copy test inputs, not ignored build artifacts.
4. Verify that the destination discovers the same relevant tests as the source using the appropriate test targets and `--list`. Account for every copied test and report any omissions or discovery blockers before starting task work.
5. Use the destination worktree as the session directory. In the opening handoff, name the task, link the controlling PRD and any delta, and state the review stop. Keep requirements in the PRDs.

Check that the destination has `AGENTS.md` and the named specs before starting. Preserve any existing destination edits. Regenerate local build setup as needed using the instructions below.

## Build and verification
- Before developing tests, selecting local versus checked-in coverage, or completing feature verification, read [Compiler test policy](.opencode/context/testing-policy.md).
- The executable is `openvaf-r` from package `openvaf-driver`; the compiler library is the separate `openvaf` package. LLVM-backed crates have **no default LLVM feature**. Use one matching feature and installed LLVM prefix (e.g. `LLVM_SYS_211_PREFIX=/usr/lib/llvm-21` with `--features llvm21`); do not blindly run bare workspace `cargo build`/`cargo test`.
- `./configure` selects installed LLVM 18–21 (newest first) and writes ignored `.llvm-version`; `./build.sh --release`, `./build.sh --test`, and `./build.sh --clippy` load that file, set the LLVM prefix/PATH, and pass the feature. For focused Cargo arguments use `./build.sh --test -- --package openvaf --test integration <filter>`. The manifests also define `llvm22`, but `configure`/`build.sh` do not support it.
- For direct, focused runs: `cargo test -p openvaf --features llvm21 --test integration -- <filter>` (set the matching `LLVM_SYS_211_PREFIX` and LLVM `bin` on PATH). CI builds/tests LLVM-backed packages individually (`openvaf-driver`, `openvaf`, `osdi`, `mir_llvm`) to avoid workspace feature unification compiling multiple llvm-sys versions.
- Before running `openvaf` integration tests, populate `external/vacask` with `git submodule update --init --recursive`: the custom harness enumerates its `devices/` directories even when those cases are ignored. `RUN_DEV_TESTS=1` enables real-world models from `integration_tests/` and VACASK; `RUN_SLOW_TESTS=1` enables slow tests locally (CI also enables these). Both variables are checked for **presence**, not value.
- `openvaf/openvaf/tests/integration.rs` and other `harness = false` test targets use `lib/mini_harness`: the filter after `--` is a substring of the case name; use `--list` to discover names. Snapshot expectations live in `openvaf/test_data/**/*.snap`; `UPDATE_EXPECT=1` updates `expect-test` snapshots, but some expected output is hard-coded in test source.
- CI checks `cargo fmt -- --check` and `cargo machete`; `.github/workflows/rust-ci.yml` is the current build/test matrix. `local_ci.sh` is not a drop-in LLVM-aware substitute: its Cargo commands omit LLVM features and `typos -w` edits files.

## Where changes belong
- Compiler pipeline is split across `openvaf/` crates: syntax/preprocessing → HIR/type analysis → MIR/autodiff/optimization → `mir_llvm`/`linker` → OSDI output. `openvaf/openvaf` coordinates compilation; `openvaf/openvaf-driver` handles CLI. `lib/` has shared utilities; `verilogae/` contains Python/FFI bindings, with tasks under `cargo xtask verilogae`; `sourcegen/` contains Rust code generators.
- For simulator-facing changes, check `openvaf/osdi/header/osdi_0_5.h` and related generated code/ABI together. The header declares OSDI **0.5**; `CLAUDE.md` still calls 0.4 current and incorrectly says LLVM 18 must be built from source. Prefer manifests, scripts, and the header over those stale claims.

## Agent skills

### Issue tracker

Issues are tracked in GitHub Issues on `deutzlukas-hub/OpenVAF-Reloaded` (this fork, not upstream). See `docs/agents/issue-tracker.md`.

### Triage labels

The five canonical triage roles use their default label strings (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `GLOSSARY.md` at the repo root, decision records in `docs/decisions/`. See `docs/agents/domain.md`.
