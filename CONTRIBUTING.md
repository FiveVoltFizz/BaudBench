# Contributing

You can work on one side without the other.

- **Firmware, no UI:** port a chip by adding a crate in `fw/targets/`. The
  [porting guide](docs/porting.md) lists what it has to supply. Check it with
  `bbench capture 5 out.bbench serial://<port>` and `bbench report out.bbench`.
- **An instrument, no Rust:** write a [plugin](docs/plugins.md) in any language and check
  it with `bbench check`. Useful ones are welcome in `plugins/`.
- **UI, no hardware:** open anything in `fixtures/`, or a simulated board such as
  `sim://i2c-stuck-bus`. `--shot` renders a screenshot for your pull request; see
  [development](docs/development.md).
- **Protocol:** the Rust crate is the source of truth. Change it, run
  `bbench-protogen` to regenerate the C header and vectors, and update the
  [wire format](docs/wire-spec.md). Frames that existing probes send must keep
  their meaning.

Before opening a pull request:

```bash
cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
```

A bug that a recording shows is easiest to fix with the recording attached. It
contains everything your console printed, so check it for secrets first.

Contributions are accepted under both licences of the project.
