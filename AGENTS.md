## Project Structure

- `src/worker/` contains the Mega downloader worker code.
- `src/app/` contains the Iced GUI code. `src/app/host.rs` lists what it needs from the system it runs on.
- `src/cli/` contains the CLI code.
- `src/config/` contains the settings, app folders and proxy parsing.
- `src/session/` contains the transfer session shared by the GUI and CLI, and saved downloads.
- `android/` contains the Android app, a Cargo workspace of its own that builds the shared GUI with a fork of iced.
- `ios/` contains the iOS app, built the same way. `ios/iced.patch` holds what the fork lacks on iOS, and `ios/fetch-iced.sh` applies it.
- `docs/solutions/` stores documented solutions to past problems and practices, organized by category with YAML frontmatter (`module`, `tags`, `problem_type`); relevant when implementing or debugging in documented areas.
- `docs/CONCEPTS.md` stores shared project vocabulary and is the only canonical location for concepts documentation.

## Development Rules

- Run `cargo fmt` and `cargo clippy` after editing Rust code, resolve lints where reasonable. In `android/`, run `cargo fmt` and `cargo ndk --platform 26 -t arm64-v8a clippy`.
- When a dependency changes in `Cargo.toml`, update `android/Cargo.lock` and `ios/Cargo.lock` too. Their builds use `--locked`. Run `ios/fetch-iced.sh` before Cargo commands in `ios/`.
- Prefer `cargo nextest run` for Rust tests when `cargo-nextest` is available; otherwise use `cargo test`.

## Test Organization

Pick the smallest layout that fits:

| Situation | Layout | Example |
| --- | --- | --- |
| A few short tests for one file | Inline `mod tests { ... }` at the end of that file | `src/app/metrics.rs` |
| Tests for a module that has a folder, or an inline module that has outgrown its file | `tests.rs` in the module's folder | `src/app/tests.rs`, `src/worker/client/tests.rs` |
| Many tests that cover several topics | `tests/` folder with a `mod.rs` and one file per topic | `src/session/tests/`, `src/worker/tests/` |
| Running the built program | Cargo integration test in the top-level `tests/` folder | `tests/cli.rs` |

- Name topic files after the behavior, such as `tests/naming.rs`. Never add `*_tests.rs` files beside production code.
- When a `tests.rs` starts to cover several topics, split it into a `tests/` folder and keep only shared helpers in `mod.rs`.
- Put fakes, fixtures and local servers inside a `tests` module. When other modules need them, declare that module `pub(crate) mod tests` and import from it, as with `crate::worker::tests::fake_driver`.

### Keep Test Code Out of Production Code

- The only thing `#[cfg(test)]` may gate is a `mod tests` declaration. This includes combined forms such as `cfg(all(test, feature = "gui"))`.
- Never add test-only functions, constructors, constants, fields or branches to production code. Never write `cfg(any(..., test))` to keep an unused function alive for tests.
- To check private state, put the test or a small helper in the `tests` module of the code that owns it. Child modules can read their parent's private items.
- To replace a dependency, pass it through an interface production also uses. `MegaClient::new` takes the API origin and `TransferSession` takes any `DownloadDriver`.
- If production code only builds with a feature, gate its tests with that feature inside the `tests` module.

## Test Quality Policy

- Tests must verify real behavior through the full stack where possible
- Mocks are ONLY acceptable for external services (third-party APIs, email, payment providers)
- If you mock a database query or internal service, justify WHY in a code comment
- NEVER mock the thing you are testing
- Prefer integration-style tests over heavily mocked unit tests
- Fixtures must reflect realistic data, not minimal placeholders
- Include edge cases in fixture data (empty strings, unicode, boundary values)
- If a fixture represents a user, give it realistic attributes - not 'name="test" email="test@test.com"
- Test five scenarios per feature: happy path, validation errors, auth failures, downstream failures, edge cases
  For every test, ask: "If someone subtly breaks this feature, will THIS test actually fail?"
- For every test, ask: "Am I testing that the code works, or just that it runs without errors?"

### Anti-Patterns

- Write tests that import non-existent classes
- Claim tests pass without showing actual test output
- Mock internal code just to make tests easier to write
- Create fixtures with placeholder data like 'name="test"' or value=123
- Write tests that only verify "no exception was raised"
