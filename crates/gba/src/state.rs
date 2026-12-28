//! Save states in `intact-state`'s format, marked as this core's.

pub use intact_state::{
    Format, Header, StateError, fingerprint, snapshot, snapshot_enum,
};

// The version is bumped by hand when a field keeps its name and type but changes what it means,
// and when `stand-in/bios.bin` changes: the CPU, the stack and the game's memory may hold places in it.
pub(crate) const FORMAT: Format = Format::new(*b"INTACTGA", 3);
