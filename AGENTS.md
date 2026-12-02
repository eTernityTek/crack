# Working on MAGE

MAGE is a desktop coding agent written in Rust with GPUI. One crate: the agent loop
(`src/agent.rs`), providers (`src/providers/`), tools (`src/tools.rs` and the modules
it calls), and the window (`src/ui/`).

## Commands

Run everything inside the dev shell (`nix-shell`, or `nix develop`).

- `just check`: formatting, clippy on every build type, and the unit tests. It must
  pass before every commit.
- `cargo test --features yolo --test e2e`: end-to-end runs of the real binary against
  the scripted mock provider (`examples/mock_provider.rs`).
- `just dev`: run the window from a debug build.

`just check` finishes with a build without default features, so rebuild
(`cargo build`) before running `target/debug/mage` with a cloud provider.

## Testing

- New behaviour gets unit tests, and an end-to-end test against the mock when it
  touches the agent loop or a provider. Teach the mock what's needed.
- Check window changes in a real window, not only in tests.
- **Keep `TESTING.md` current.** Whatever ships without being checked against the
  real thing (a provider's live API, a platform, a person clicking through the
  window) goes on its list, with how to check it. When you check an item, move it to
  **Checked** with the date and how. Read it before release work.
- **Releases:** before tagging vX.Y.Z, set that version in Cargo.toml and write its
  section in `CHANGELOG.md`; the release workflow publishes that section as the
  release's description.

## Style

- Comments and messages in plain, complete sentences; say what something is for.
- Keep changes focused, and match the surrounding code.
- Commit and push each finished, checked piece of work on its own.
