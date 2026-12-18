# Contributing

DeskHopper's default behaviour stays the same for everyone who updates. New behaviour ships as an optional feature that users turn on in `config.toml`.

## Adding a feature

1. Add a module under `src/features/`, for example `src/features/my_feature.rs`.
2. Add a `bool` key for it to `FeaturesConfig` in `src/features/mod.rs`. It must default to `false`.
3. Start and stop the feature from `features::apply`. It is called at startup and on **Reload Config**, so turning the key off must undo everything the feature set up (hooks, threads, hotkeys).
4. Add the key, commented, to `DEFAULT_CONFIG_TOML` in `src/main.rs`.
5. Add tests for the feature's logic in its module.
6. Add a row for the key to the `[features]` table in `README.md`.

`src/features/wrap.rs` is a working example.

## Changing default behaviour

A pull request that changes what DeskHopper does with the default config, or removes existing behaviour, needs the maintainer's approval before it is merged. Say so in the PR description.

## Checks

Pull requests run `cargo test` and build the x64 and ARM64 installers on GitHub Actions. They also run a secret scan.
