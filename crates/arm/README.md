# intact-arm

The ARM7TDMI (ARMv4T) and the ARM946E-S (ARMv5TE) in safe Rust: the CPUs of the Game Boy Advance, the
Nintendo DS, the Dreamcast's sound and one Super Nintendo cartridge. It runs an instruction at a
time against a `Bus` you write, and makes every access and internal cycle there in order, so that the
console around it can count its own time.

It is made for [intact-gba](https://crates.io/crates/intact-gba) and the other Intact cores, and its
API follows what they need. It is still at 0.1, so that may change.

```sh
cargo add intact-arm
```

It needs Rust 1.89 or later. The [documentation](https://docs.rs/intact-arm) has an example.

It passes SingleStepTests' ARM7TDMI cases, each access they make included, but for coprocessor 14's,
which hardware answers otherwise. The ARM946E-S has no
such tests; its instructions follow ARM's manuals and GBATEK.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
