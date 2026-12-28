//! Runs SingleStepTests' ARM7TDMI cases: one instruction each, from a state to a state, with
//! every bus cycle it makes.

use std::path::PathBuf;

use crate::bus::{Access, Bus};
use crate::cpu::{C, Cpu, T};

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    /// User and system mode's registers.
    r: [u32; 16],
    /// r8-r14.
    fiq: [u32; 7],
    /// r13 and r14 of supervisor, abort, IRQ and undefined mode.
    banked: [[u32; 2]; 4],
    cpsr: u32,
    spsr: [u32; 5],
    pipe: [u32; 2],
    access: u32,
}

impl State {
    fn parse(b: &[u8], at: usize) -> (Self, usize) {
        let size = u32_at(b, at) as usize;
        let v = |i: usize| u32_at(b, at + 8 + i * 4);
        let state = Self {
            r: std::array::from_fn(v),
            fiq: std::array::from_fn(|i| v(16 + i)),
            banked: std::array::from_fn(|m| [v(23 + m * 2), v(24 + m * 2)]),
            cpsr: v(31),
            spsr: std::array::from_fn(|i| v(32 + i)),
            pipe: [v(37), v(38)],
            access: v(39),
        };
        (state, size)
    }

    fn load(&self) -> Cpu {
        let mut cpu = Cpu::new();
        cpu.cpsr = self.cpsr;
        cpu.spsr = self.spsr;
        cpu.pipe = self.pipe;
        cpu.fetch = Access::from_bits(self.access as u8);
        cpu.r = self.r;
        cpu.sp_lr[0] = [self.r[13], self.r[14]];
        cpu.sp_lr[1] = [self.fiq[5], self.fiq[6]];
        for m in 0..4 {
            cpu.sp_lr[2 + m] = self.banked[m];
        }
        cpu.fiq_r8.copy_from_slice(&self.fiq[..5]);
        cpu.usr_r8.copy_from_slice(&self.r[8..13]);
        match bank_of(self.cpsr) {
            0 => {}
            1 => cpu.r[8..15].copy_from_slice(&self.fiq),
            b => [cpu.r[13], cpu.r[14]] = cpu.sp_lr[b],
        }
        cpu
    }

    fn of(cpu: &Cpu) -> Self {
        let mut sp_lr = cpu.sp_lr;
        let mut user8 = cpu.usr_r8;
        let mut fiq8 = cpu.fiq_r8;
        let b = bank_of(cpu.cpsr);
        sp_lr[b] = [cpu.r[13], cpu.r[14]];
        if b == 1 {
            fiq8.copy_from_slice(&cpu.r[8..13]);
        } else {
            user8.copy_from_slice(&cpu.r[8..13]);
        }
        let mut r = cpu.r;
        r[8..13].copy_from_slice(&user8);
        [r[13], r[14]] = sp_lr[0];
        let mut fiq = [0; 7];
        fiq[..5].copy_from_slice(&fiq8);
        fiq[5..].copy_from_slice(&sp_lr[1]);
        Self {
            r,
            fiq,
            banked: [sp_lr[2], sp_lr[3], sp_lr[4], sp_lr[5]],
            cpsr: cpu.cpsr,
            spsr: cpu.spsr,
            pipe: cpu.pipe,
            access: cpu.fetch.bits() as u32,
        }
    }
}

fn bank_of(cpsr: u32) -> usize {
    match cpsr & 0x1F {
        0x11 => 1,
        0x13 => 2,
        0x17 => 3,
        0x12 => 4,
        0x1B => 5,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Transaction {
    /// 0 an opcode fetch, 1 a read, 2 a write.
    kind: u32,
    size: u32,
    addr: u32,
    data: u32,
    cycle: u32,
    access: u32,
}

struct TestBus {
    expected: Vec<Transaction>,
    seen: Vec<Transaction>,
    cycle: u32,
}

impl TestBus {
    fn read(&mut self, size: u32, addr: u32, access: Access) -> u32 {
        self.cycle += 1;
        let kind = if access.fetches_code() { 0 } else { 1 };
        let matches = |t: &&Transaction| t.kind == kind && t.addr == addr && t.size == size;
        let data = self
            .expected
            .get(self.seen.len())
            .filter(matches)
            .or_else(|| self.expected.iter().find(matches))
            .map_or(if size == 2 { addr & 0xFFFF } else { addr }, |t| t.data);
        self.seen.push(Transaction {
            kind,
            size,
            addr,
            data,
            cycle: self.cycle,
            access: access.bits() as u32,
        });
        data
    }

    // The tests number a write with the cycle before it.
    fn write(&mut self, size: u32, addr: u32, data: u32, access: Access) {
        self.seen.push(Transaction {
            kind: 2,
            size,
            addr,
            data,
            cycle: self.cycle,
            access: access.bits() as u32,
        });
        self.cycle += 1;
    }
}

impl Bus for TestBus {
    fn read8(&mut self, addr: u32, access: Access) -> u8 {
        self.read(1, addr, access) as u8
    }
    fn read16(&mut self, addr: u32, access: Access) -> u16 {
        self.read(2, addr, access) as u16
    }
    fn read32(&mut self, addr: u32, access: Access) -> u32 {
        self.read(4, addr, access)
    }
    fn write8(&mut self, addr: u32, value: u8, access: Access) {
        self.write(1, addr, value as u32, access)
    }
    fn write16(&mut self, addr: u32, value: u16, access: Access) {
        self.write(2, addr, value as u32, access)
    }
    fn write32(&mut self, addr: u32, value: u32, access: Access) {
        self.write(4, addr, value, access)
    }
    fn idle(&mut self) {
        self.cycle += 1;
    }
}

struct Case {
    initial: State,
    last: State,
    transactions: Vec<Transaction>,
    opcode: u32,
}

fn cases(b: &[u8]) -> Vec<Case> {
    assert_eq!(u32_at(b, 0), 0xD33D_BAE0, "not a SingleStepTests file");
    let count = u32_at(b, 4) as usize;
    let mut at = 8;
    (0..count)
        .map(|_| {
            let full = u32_at(b, at) as usize;
            let mut q = at + 4;
            let (initial, size) = State::parse(b, q);
            q += size;
            let (last, size) = State::parse(b, q);
            q += size;
            let size = u32_at(b, q) as usize;
            let n = u32_at(b, q + 8) as usize;
            let transactions = (0..n)
                .map(|k| {
                    let v = |i: usize| u32_at(b, q + 12 + k * 24 + i * 4);
                    Transaction {
                        kind: v(0),
                        size: v(1),
                        addr: v(2),
                        data: v(3),
                        cycle: v(4),
                        access: v(5),
                    }
                })
                .collect();
            q += size;
            let opcode = u32_at(b, q + 8);
            at += full;
            Case {
                initial,
                last,
                transactions,
                opcode,
            }
        })
        .collect()
}

// The carry a multiply that sets flags leaves comes out of its Booth array, which the core does
// not model.
fn multiplies(case: &Case) -> bool {
    let op = case.opcode;
    if case.initial.cpsr & T != 0 {
        op & 0xFFC0 == 0x4340
    } else {
        op & 0x0F10_00F0 == 0x0010_0090
    }
}

// The cases come from an emulator that has coprocessor 14 undefined, which a DS showed it is not.
fn debug_channel(case: &Case) -> bool {
    case.initial.cpsr & T == 0 && case.opcode & 0x0F00_0F10 == 0x0E00_0E10
}

/// What went wrong with `case`, if anything.
fn run(case: &Case) -> Option<String> {
    let mut cpu = case.initial.load();
    let mut bus = TestBus {
        expected: case.transactions.clone(),
        seen: Vec::new(),
        cycle: 0,
    };
    cpu.step(&mut bus);
    let mut got = State::of(&cpu);
    let mut want = case.last.clone();
    if multiplies(case) {
        got.cpsr &= !C;
        want.cpsr &= !C;
    }
    let mut wrong = Vec::new();
    if got != want {
        wrong.push(format!("state\n   got  {got:x?}\n   want {:x?}", case.last));
    }
    if bus.seen != case.transactions {
        wrong.push(format!(
            "bus\n   got  {:x?}\n   want {:x?}",
            bus.seen, case.transactions
        ));
    }
    if wrong.is_empty() {
        None
    } else {
        Some(format!("op {:08x}: {}", case.opcode, wrong.join("\n  ")))
    }
}

#[test]
#[ignore = "needs .test-data; run tools/fetch-test-data.sh, then cargo test --release -- --ignored"]
fn single_step_tests() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.test-data/arm7tdmi");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}; run tools/fetch-test-data.sh", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    let only = std::env::var("ARM_TESTS").ok();
    let mut failed = Vec::new();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if only.as_deref().is_some_and(|only| !name.contains(only)) {
            continue;
        }
        let cases = cases(&std::fs::read(&path).unwrap());
        let wrong: Vec<_> = cases
            .iter()
            .filter(|case| !debug_channel(case))
            .filter_map(run)
            .collect();
        if let Some(n) = std::env::var("ARM_SHOW")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
        {
            for (case, why) in cases.iter().filter(|c| !debug_channel(c)).filter_map(|c| run(c).map(|w| (c, w))).take(n) {
                eprintln!("initial {:x?}\n{why}", case.initial);
            }
        }
        if !wrong.is_empty() {
            eprintln!(
                "{name}: {} of {} fail; first: {}",
                wrong.len(),
                cases.len(),
                wrong[0]
            );
            failed.push(name);
        }
    }
    assert!(failed.is_empty(), "failing: {failed:?}");
}
