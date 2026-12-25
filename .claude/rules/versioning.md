# Versioning

The version is `X.Y.Z`, set once in `[workspace.package]` of the root `Cargo.toml`.

- `X` is changed by the user only. Never change it.
- `Y` goes up by one for each new feature, and `Z` resets to 0.
- `Z` goes up by one for each bugfix.
- Commit the bump with its feature or fix, including the updated `Cargo.lock` (`cargo check` refreshes it).
- Changes that are neither (docs, rules, tests, refactoring) leave the version alone.
