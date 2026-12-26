//! A deliberately separate development KEX. The foreground Memo keeps
//! using the parent until a fresh, single-implementation KEX is verified.
use super::{ACTIVE, ARMS, Arm, Counts, GENERATION, VISITED, reference, run};
use alloc::{format, string::String};
use core::{fmt::Write, hint::black_box};
use sha2::{Digest, Sha256};

const ROUNDS: usize = 6;
const WORK: usize = 256 * 1024;
const CORPUS: [(&str, usize); 3] = [
    ("出張の持ち物\n- [ ] きっぷ\n- [x] 手帳\nメモです。\n", 3),
    ("朝、東の窓辺で資料を読み、移動の順序を確かめた。🍊\n", 512),
    ("\t- [X] 図面を照合\n- [ ] 問合せ\n- [x] 返信\n", 512),
];

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(2 * bytes.len());
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn verify(text: &str, sum: &mut Sha256) -> Option<Counts> {
    let expected = reference(text);
    if run(ACTIVE, text) != expected || ARMS.iter().any(|arm| run(arm.scan, text) != expected) {
        return None;
    }
    sum.update((text.len() as u32).to_le_bytes());
    sum.update(text.as_bytes());
    for n in [
        expected.lines,
        expected.characters,
        expected.pending,
        expected.done,
    ] {
        sum.update(n.to_le_bytes());
    }
    Some(expected)
}

fn leaf(arm: Arm) -> Option<String> {
    let (start, end) = (arm.region)();
    let size = end.checked_sub(start)?;
    if !(32..=4096).contains(&size) || size % 4 != 0 || start != arm.scan as usize {
        return None;
    }
    // SAFETY: these are this binary's linker-defined section boundaries,
    // containing one static freestanding leaf in a readable RX mapping.
    let region = unsafe { core::slice::from_raw_parts(start as *const u8, size) };
    Some(format!(
        "A {} {start} {size} {}\n",
        arm.width,
        hex(&Sha256::digest(region))
    ))
}

fn clock() -> u64 {
    let ticks: u64;
    // SAFETY: read the same architectural virtual clock as the other Dawn trials.
    unsafe {
        core::arch::asm!("isb","mrs {}, cntvct_el0",out(reg) ticks,options(nostack,preserves_flags));
    }
    ticks
}

fn time(arm: Arm, text: &str, expected: Counts) -> Option<u64> {
    let start = clock();
    for _ in 0..WORK / text.len() {
        if black_box(run(arm.scan, black_box(text))) != expected {
            return None;
        }
    }
    let ticks = clock().checked_sub(start)?;
    (ticks > 0).then_some(ticks)
}

type Samples = [[[u64; 4]; ROUNDS]; 3];

fn median(data: &[[u64; 4]; ROUNDS], slot: usize, direction: usize) -> u64 {
    let mut values = [
        data[direction][slot],
        data[direction + 2][slot],
        data[direction + 4][slot],
    ];
    values.sort_unstable();
    values[1]
}

// Equal weight for three independent tasks. A win in just one order or at
// the expense of another task cannot displace Memo.
fn select(samples: &Samples) -> usize {
    let mut choice = 0;
    let mut best = u128::MAX;
    'arm: for slot in 1..ARMS.len() {
        let mut worst = 0;
        for order in 0..=1 {
            let mut cost = 0;
            for workload in samples {
                let old = median(workload, 0, order) as u128;
                let new = median(workload, slot, order) as u128;
                if new > old {
                    continue 'arm;
                }
                cost += (new * 1_000_000).div_ceil(old);
            }
            if cost > 2_850_000 {
                continue 'arm;
            }
            worst = worst.max(cost);
        }
        if worst < best {
            best = worst;
            choice = slot;
        }
    }
    choice
}

// Keep a neighbour of the winner, but also explore the widest gap in
// previously measured word groups. Never return a tried group as a child.
fn proposal(slot: usize) -> String {
    let current = ARMS[slot].width;
    let visited = ARMS.iter().fold(VISITED, |m, a| m | (1 << a.width));
    let mut seen = visited;
    let mut result = format!("N {} {current} {visited:08x}", GENERATION + 1);
    for i in 0..3 {
        let next = (1u32..32)
            .filter(|w| seen & (1 << w) == 0)
            .max_by_key(|&w| {
                let near = u32::MAX - w.abs_diff(current);
                if i == 0 {
                    near
                } else {
                    (0u32..32)
                        .filter(|k| seen & (1 << k) != 0)
                        .map(|k| w.abs_diff(k))
                        .min()
                        .unwrap_or(0)
                }
            });
        let Some(width) = next else {
            break;
        };
        seen |= 1 << width;
        let _ = write!(result, " {width}");
    }
    result
}

pub(crate) fn report(nonce: &str) -> Option<String> {
    if nonce.len() != 12 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hz: u64;
    // SAFETY: this is a read of the virtual clock frequency.
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0",out(reg) hz,options(nomem,nostack,preserves_flags));
    }
    if hz == 0 {
        return None;
    }
    let mut log = format!("KNOTE2 {nonce} {GENERATION} {VISITED:08x} {hz}\n");
    for arm in ARMS {
        log.push_str(&leaf(arm)?);
    }
    let mut transcript = Sha256::new();
    let mut count = 0;
    for pad in 0..32 {
        let prefix = " ".repeat(pad);
        for item in [
            "",
            "\n",
            "\n\n",
            "- [ ]",
            "- [x]📝",
            "- [X]\r\n",
            "- [a]",
            "\t- [ ]\n- [x]\n",
            "\0",
            "e\u{301}",
        ] {
            verify(&format!("{prefix}{item}"), &mut transcript)?;
            count += 1;
        }
    }
    let mut samples: Samples = Default::default();
    for (case, (pattern, n)) in CORPUS.into_iter().enumerate() {
        let text = pattern.repeat(n);
        let expected = verify(&text, &mut transcript)?;
        count += 1;
        for (round, row) in samples[case].iter_mut().enumerate() {
            // One Williams design in each direction per repetition. Each
            // arm visits every position and follows every other arm once.
            // Keep the raw ordered ticks in the journal for independent replay.
            for offset in 0..ARMS.len() {
                write!(log, "T{case}{round}{offset}").ok()?;
                let mut order = [0; 4];
                for (step, index) in order.iter_mut().take(ARMS.len()).enumerate() {
                    let pos = if round % 2 == 0 {
                        step
                    } else {
                        ARMS.len() - 1 - step
                    };
                    *index = (offset + [0, 1, 3, 2][pos]) % ARMS.len();
                    write!(log, "{index}").ok()?;
                }
                for &slot in &order[..ARMS.len()] {
                    let ticks = u32::try_from(time(ARMS[slot], &text, expected)?).ok()?;
                    row[slot] += u64::from(ticks);
                    write!(log, "{ticks:08x}").ok()?;
                }
                log.push('\n');
            }
        }
    }
    writeln!(log, "V {count} {}", hex(&transcript.finalize())).ok()?;
    if ARMS.len() > 1 {
        writeln!(log, "{}", proposal(select(&samples))).ok()?;
    } else {
        writeln!(log, "P {}", ARMS[0].width).ok()?;
    }
    (log.len() <= 4000).then_some(log)
}
