//! What the CPU is wired to: the console's memory and clock.

/// How the CPU drives a bus cycle: sequential (the address after the last one) or not, and
/// whether it fetches an opcode. Wait states depend on both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access(u8);

impl Access {
    /// To an address of its own.
    pub const NONSEQ: Self = Self(0);
    /// To the address after the last one.
    pub const SEQ: Self = Self(1);
    /// An opcode fetch.
    pub const CODE: Self = Self(2);
    /// The write of a swap, which holds the bus since its read.
    pub const LOCK: Self = Self(8);

    /// As bits: 0 for a sequential one, 1 for an opcode fetch, 3 for [`Access::LOCK`].
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// What [`Access::bits`] gave, but for the lock.
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 3)
    }

    /// Whether it goes to the address after the last one.
    pub const fn sequential(self) -> bool {
        self.0 & 1 != 0
    }

    /// Whether it fetches an opcode.
    pub const fn fetches_code(self) -> bool {
        self.0 & 2 != 0
    }

    /// The same as an opcode fetch.
    pub const fn code(self) -> Self {
        Self(self.0 | 2)
    }
}

/// What the CPU reads and writes through. Addresses come as the instruction made them,
/// unaligned too; the bus forces them to the access's size.
///
/// The methods hidden from the documentation are shortcuts for intact-gba, which may change in any
/// version; a bus without them works the same.
pub trait Bus {
    /// A byte read by the CPU.
    fn read8(&mut self, addr: u32, access: Access) -> u8;
    /// The aligned halfword `addr` is in.
    fn read16(&mut self, addr: u32, access: Access) -> u16;
    /// The aligned word `addr` is in.
    fn read32(&mut self, addr: u32, access: Access) -> u32;
    /// A Thumb opcode fetch, `access` being a code one.
    fn fetch16(&mut self, addr: u32, access: Access) -> u16 {
        self.read16(addr, access)
    }
    /// An ARM opcode fetch, `access` being a code one.
    fn fetch32(&mut self, addr: u32, access: Access) -> u32 {
        self.read32(addr, access)
    }
    /// `fetch16` with no transfer waiting.
    #[doc(hidden)]
    fn fetch16_ready(&mut self, addr: u32, access: Access) -> u16 {
        self.fetch16(addr, access)
    }
    /// `fetch32` with no transfer waiting.
    #[doc(hidden)]
    fn fetch32_ready(&mut self, addr: u32, access: Access) -> u32 {
        self.fetch32(addr, access)
    }
    /// A byte written by the CPU.
    fn write8(&mut self, addr: u32, value: u8, access: Access);
    /// Writes the aligned halfword `addr` is in.
    fn write16(&mut self, addr: u32, value: u16, access: Access);
    /// Writes the aligned word `addr` is in.
    fn write32(&mut self, addr: u32, value: u32, access: Access);
    /// One cycle in which the CPU works inside and leaves the bus alone.
    fn idle(&mut self);
    /// A data read of `size` bytes that can be made with nothing else to do on the way, with
    /// `extra` internal cycles after it: none where the usual way must be taken. The value
    /// is the aligned halfword or word, as `read16` or `read32` give it.
    #[inline(always)]
    #[doc(hidden)]
    fn quick_read(&mut self, _addr: u32, _size: u32, _extra: u64) -> Option<u32> {
        None
    }
    /// `quick_read` for a write of the low `size` bytes of `value`; false where the usual way
    /// must be taken.
    #[inline(always)]
    #[doc(hidden)]
    fn quick_write(&mut self, _addr: u32, _size: u32, _value: u32) -> bool {
        false
    }
    /// For `count` words from `addr` on, all in one region, that can be read or written with
    /// nothing else to do on the way and `extra` internal cycles after: the memory they are
    /// in and the mask for an address in it. The clock has then run on past them all.
    #[inline(always)]
    #[doc(hidden)]
    fn quick_words(
        &mut self,
        _addr: u32,
        _count: u32,
        _extra: u64,
        _write: bool,
    ) -> Option<(&mut [u8], usize)> {
        None
    }
    /// A Thumb refill's two fetches, from `addr` (not sequential) and the halfword after it,
    /// where nothing else happens on the way: both halfwords, the first low. `None` where
    /// they must be fetched one by one.
    #[inline(always)]
    #[doc(hidden)]
    fn quick_refill16(&mut self, _addr: u32) -> Option<u32> {
        None
    }
    /// Asks whoever runs the CPU to stop a run of instructions and look at its state again.
    #[doc(hidden)]
    fn stop_run(&mut self) {}
    /// Whether the CPU is an ARM946E-S (ARMv5TE) rather than an ARM7TDMI: a constant for each
    /// bus, so the other one's code folds away. For an ARM946E-S the bus also overlaps an
    /// instruction's data access with its opcode fetch where the two can go at once.
    #[inline(always)]
    fn v5(&self) -> bool {
        false
    }
    /// Where the exception vectors are.
    #[inline(always)]
    fn vectors(&self) -> u32 {
        0
    }
    /// Whether a load into r15 takes its bit 0 as the Thumb state, as ARMv5 does.
    #[inline(always)]
    fn loads_switch(&self) -> bool {
        self.v5()
    }
    /// An LDM begins, whose loads the ARM9 does not run at once with the fetch before them.
    #[inline(always)]
    #[doc(hidden)]
    fn loading_many(&mut self) {}
    /// An MRC from coprocessor 15, the ARM946E-S's system control. `op` is the whole instruction:
    /// the register is in its CRn (bits 16-19), CRm (0-3) and opcode 2 (5-7) fields. `None` where
    /// there is none, which is an undefined instruction.
    fn read_cp15(&mut self, _op: u32) -> Option<u32> {
        None
    }
    /// An MCR to coprocessor 15, `op` as for [`Bus::read_cp15`]; false where there is none.
    fn write_cp15(&mut self, _op: u32, _value: u32) -> bool {
        false
    }
}

impl intact_state::Snapshot for Access {
    fn layout(out: &mut String) {
        out.push_str("Access");
    }
    fn save_to(&self, out: &mut Vec<u8>) {
        out.push(self.0);
    }
    fn load_from(
        &mut self,
        r: &mut intact_state::Reader,
        from: &intact_state::Layout,
    ) -> Result<(), intact_state::StateError> {
        if !matches!(from, intact_state::Layout::Plain(name) if name == "Access") {
            return Err(intact_state::StateError::Incompatible);
        }
        self.0 = r.tag()? & 0xB;
        Ok(())
    }
}
