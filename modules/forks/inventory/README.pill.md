# Forked `inventory` 0.3.24

`modules/forks` is where the workspace keeps third-party source it carries
itself and modifies; this is its first entry.

`inventory` registers `#[component]`, `#[system]`, `#[resource]`, `#[asset]`
and value-type submissions through `.init_array` constructors. Upstream marks
the link section only for a fixed list of `target_os` values, and `espidf` is
not on it, so every constructor was dropped on the device: the image booted,
`inventory::iter` counted nothing, and the first system spawn failed with
"component ... not registered".

## The delta

Two lines in `src/lib.rs`, in the `.init_array` `cfg_attr` list, next to the
other ELF operating systems:

```rust
all(target_os = "espidf", not(target_arch = "xtensa")),
```

and a second arm beside it for the Xtensa chips:

```rust
#[cfg_attr(
    all(target_os = "espidf", target_arch = "xtensa"),
    link_section = ".ctors",
)]
```

Nothing else differs from the published crate. The source is the normalized
`Cargo.toml` plus `src/` from `inventory-0.3.24.crate`; `Cargo.toml.orig` is
upstream's own manifest, kept as published.

Why two sections: `do_global_ctors` in ESP-IDF's `components/esp_system/startup.c`
walks `__init_array_start..__init_array_end`, and each chip's linker script
brackets those symbols around a different output section - `.init_array` on
RISC-V, whose gcc is built with `--enable-initfini-array`, and `.ctors` on
Xtensa, whose gcc emits that section instead. A constructor placed in the
section the script does not bracket is linked into an orphan section that
nothing calls: the ESP32-C6 image registered everything, and the ESP32-S3 image
booted, logged and then stopped with "registered no components or systems".

## How it is wired

`modules/Cargo.toml` patches the crates.io copy:

```toml
[patch.crates-io]
inventory = { path = "forks/inventory" }
```

A patch applies to every dependent in the workspace, host builds included. On
the host the added `target_os` is simply never true, so the expansion is
unchanged.

`pill_engine` names the version exactly (`inventory = "=0.3.24"`). A `[patch]`
entry only takes effect when its version is the one cargo resolves, and a
caret requirement would let the registry's newer 0.3.x win instead, leaving the
patch unused.

## When upstream fixes it

Delete the patch and this directory once `inventory` lists `espidf` itself.
The upstream change is a one-line addition to that same list.

## Updating

Copy a new release over this directory and re-apply the one line. The version
in `Cargo.toml` must match the release, because a `[patch]` entry only
substitutes a crate whose version satisfies the dependents' requirement.
