//! The ARM CPUs of the Game Boy Advance, the Nintendo DS and other consoles, in safe Rust: the
//! ARM7TDMI and the ARM946E-S, instruction by instruction, with every access and internal cycle
//! made in order on the [`Bus`](bus::Bus) of the console around it.
//!
//! ```
//! use intact_arm::bus::{Access, Bus};
//! use intact_arm::cpu::Cpu;
//!
//! /// Memory with no wait states, over and over.
//! struct Memory {
//!     bytes: [u8; 0x100],
//!     cycles: u64,
//! }
//!
//! impl Bus for Memory {
//!     fn read8(&mut self, addr: u32, _: Access) -> u8 {
//!         self.cycles += 1;
//!         self.bytes[addr as usize % 0x100]
//!     }
//!     fn read16(&mut self, addr: u32, _: Access) -> u16 {
//!         self.cycles += 1;
//!         let at = (addr & !1) as usize % 0x100;
//!         u16::from_le_bytes(self.bytes[at..at + 2].try_into().unwrap())
//!     }
//!     fn read32(&mut self, addr: u32, _: Access) -> u32 {
//!         self.cycles += 1;
//!         let at = (addr & !3) as usize % 0x100;
//!         u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap())
//!     }
//!     fn write8(&mut self, addr: u32, value: u8, _: Access) {
//!         self.cycles += 1;
//!         self.bytes[addr as usize % 0x100] = value;
//!     }
//!     fn write16(&mut self, addr: u32, value: u16, _: Access) {
//!         self.cycles += 1;
//!         let at = (addr & !1) as usize % 0x100;
//!         self.bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
//!     }
//!     fn write32(&mut self, addr: u32, value: u32, _: Access) {
//!         self.cycles += 1;
//!         let at = (addr & !3) as usize % 0x100;
//!         self.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
//!     }
//!     fn idle(&mut self) {
//!         self.cycles += 1;
//!     }
//! }
//!
//! let mut memory = Memory { bytes: [0; 0x100], cycles: 0 };
//! memory.bytes[..4].copy_from_slice(&0xE3A0_002Au32.to_le_bytes()); // mov r0, #42
//! let mut cpu = Cpu::new();
//! cpu.flush(&mut memory); // starts at 0, where r15 is
//! cpu.step(&mut memory);
//! assert_eq!(cpu.r[0], 42);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod bus;
pub mod cpu;
#[cfg(test)]
mod tests;
