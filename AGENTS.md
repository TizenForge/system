system has the service app TizenForge System, Startup and the TizenForge app, on the crates of `platform`. The `lib.nativeApp` function of `loader` packages it. [README.md](README.md) describes the package, [docs/client.md](docs/client.md) describes the client API, and [docs/development.md](docs/development.md) describes the entries and the tests.

While you change code, use the dev shell of the flake. It builds for the TV, so host tests need the explicit target. Run `nix flake check` before a commit:

```sh
nix develop
cargo test --workspace --target x86_64-unknown-linux-gnu
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

- `tizenforge-system-protocol` is the wire format. A change there needs the same change in `tizenforge-system-client` and in the service.
- A new feature is its own package in [addons](https://github.com/TizenForge/addons). It belongs in System only when TizenForge needs it to start the TV or to open Home, when other apps send requests to it, or when it shares data with another part of System.
- An operation that changes the whole TV asks the user on the TV through the question dialog. Do not add a fixed list of allowed callers.
- After a change of the TizenForge app, look at the pictures of `preview/run <out folder>`.
- The TV smoke test in [docs/development.md](docs/development.md#tv-smoke-test) needs a TV. Run it only when the change affects the TV.

To test a change of `platform` or `loader` that is not pushed, follow [Test a local change](https://github.com/TizenForge/platform#test-a-local-change).
