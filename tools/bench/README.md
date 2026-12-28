# Benchmarks

Tools for making the core faster without changing what it does.

- `build.sh` builds the benchmark ROMs in `src/` into `.test-data/bench` with clang, lld and
  llvm-objcopy, and Python 3 for the header.
  Each one loads a single part of the machine the way games do: the CPU from the cartridge and
  from IWRAM, each kind of background, objects, colour effects and windows, raster effects,
  DMA, sound, timer interrupts and a busy wait for VBlank.
- `check.sh` hashes every frame and sample the core makes on its own ROMs, tonc's, jsmolka's and
  the mGBA suite in `.test-data`;
  `check.sh --save` keeps the hashes, and a later `check.sh` says which ROMs changed. Save before
  a change meant only to be faster, and check after it.
- The `bench` example times a ROM: `cargo run --release --example bench -- <rom.gba>`.
