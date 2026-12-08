# Run the fuzz targets

From the repository root, install nightly Rust and cargo-fuzz, list the
targets and run one:

```sh
rustup toolchain install nightly
cargo install cargo-fuzz --version 0.13.2 --locked
cargo +nightly fuzz list
cargo +nightly fuzz run preview_brush
```

Each target starts from its seeds in `fuzz/corpus/<target>`. The `fuzz` job in
`.github/workflows/ci.yml` shows the replay and time-boxed runs CI does for
every target. `cargo test` replays every seed without nightly Rust, and a
generated seed that no longer matches its generator fails with the command
that regenerates it.

## Reproduce a failure

Replace `<target>` and `<artifact>` with the target name and reported path:

```sh
cargo +nightly fuzz run <target> <artifact> -- -timeout=10 -rss_limit_mb=2048
cargo +nightly fuzz tmin <target> <artifact> -- -timeout=10 -rss_limit_mb=2048
```

Fix the cause, then copy the minimized input into `fuzz/corpus/<target>/` with a
descriptive name. Run `cargo test` and replay that target before committing the
fix and regression input. Keep copyrighted brush packs out of the repository.
