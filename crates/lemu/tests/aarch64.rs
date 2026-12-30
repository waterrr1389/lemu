//! Checks the AArch64 decoder against Arm's list of encodings.

use lemu::aarch64::inst::{Inst, TABLE};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::LazyLock,
};

/// `value[high:low]`
fn field(value: u32, high: u32, low: u32) -> u32 {
    value >> low & ((1 << (high - low + 1)) - 1)
}

/// An encoding as Arm's data has it, see `aarch64/extract.py`.
struct Encoding {
    name: &'static str,
    mask: u32,
    bits: u32,
    /// Masks and bits of words that are not part of it.
    refused: Vec<(u32, u32)>,
}

impl Encoding {
    fn matches(&self, raw: u32) -> bool {
        raw & self.mask == self.bits && self.refused.iter().all(|&(mask, bits)| raw & mask != bits)
    }
}

static ENCODINGS: LazyLock<Vec<Encoding>> = LazyLock::new(|| {
    let hex = |text: &str| u32::from_str_radix(text, 16).unwrap();
    let lines = include_str!("aarch64/encodings.txt").lines();
    lines
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let mut words = line.split(' ');
            let mut next = || words.next().unwrap();
            Encoding {
                name: next(),
                mask: hex(next()),
                bits: hex(next()),
                refused: words
                    .map(|word| word.strip_prefix('!').unwrap().split_once(':').unwrap())
                    .map(|(mask, bits)| (hex(mask), hex(bits)))
                    .collect(),
            }
        })
        .collect()
});

/// Why an encoding of Arm's has no row in our table.
enum Without {
    /// The row of this other encoding covers it, and does the same.
    Inside(&'static str),
    /// It is UNDEFINED at least outside Debug state, which LeMU does not have.
    Undefined,
}

const WITHOUT_ROW: &[(&str, Without)] = &[
    ("NOP_HI_hints", Without::Inside("HINT_HM_hints")),
    ("YIELD_HI_hints", Without::Inside("HINT_HM_hints")),
    ("WFE_HI_hints", Without::Inside("HINT_HM_hints")),
    ("WFI_HI_hints", Without::Inside("HINT_HM_hints")),
    ("SEV_HI_hints", Without::Inside("HINT_HM_hints")),
    ("SEVL_HI_hints", Without::Inside("HINT_HM_hints")),
    ("CSDB_HI_hints", Without::Inside("HINT_HM_hints")),
    // The forms with `lsl` only differ from the others in how they are written.
    (
        "STRB_32BL_ldst_regoff",
        Without::Inside("STRB_32B_ldst_regoff"),
    ),
    (
        "LDRB_32BL_ldst_regoff",
        Without::Inside("LDRB_32B_ldst_regoff"),
    ),
    (
        "LDRSB_64BL_ldst_regoff",
        Without::Inside("LDRSB_64B_ldst_regoff"),
    ),
    (
        "LDRSB_32BL_ldst_regoff",
        Without::Inside("LDRSB_32B_ldst_regoff"),
    ),
    ("DCPS1_DC_exception", Without::Undefined),
    ("DCPS2_DC_exception", Without::Undefined),
    ("DCPS3_DC_exception", Without::Undefined),
    ("DRPS_64E_branch_reg", Without::Undefined),
    ("UDF_only_perm_undef", Without::Undefined),
];

#[test]
fn the_table_has_the_encodings_of_arm() {
    assert_eq!(ENCODINGS.len(), 477);
    let encoding = |name: &str| ENCODINGS.iter().find(|e| e.name == name).unwrap();
    for (name, why) in WITHOUT_ROW {
        let (mask, bits) = (encoding(name).mask, encoding(name).bits);
        match why {
            Without::Inside(other) => {
                let other = encoding(other);
                assert_eq!(mask & other.mask, other.mask, "{name}");
                assert_eq!(bits & other.mask, other.bits, "{name}");
            }
            Without::Undefined => {
                for row in TABLE {
                    let common = row.mask & mask;
                    assert_ne!(row.bits & common, bits & common, "{name} and {}", row.name);
                }
            }
        }
    }
    let line = |name: &str, mask, bits| format!("{name} {mask:08x} {bits:08x}");
    let theirs: BTreeSet<_> = ENCODINGS
        .iter()
        .filter(|e| WITHOUT_ROW.iter().all(|(name, _)| e.name != *name))
        .map(|e| {
            let mnemonic = e.name.split('_').next().unwrap().to_lowercase();
            line(&mnemonic, e.mask, e.bits)
        })
        .collect();
    let ours: BTreeSet<_> = TABLE.iter().map(|r| line(r.name, r.mask, r.bits)).collect();
    let missing: Vec<_> = theirs.difference(&ours).collect();
    let extra: Vec<_> = ours.difference(&theirs).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "missing: {missing:#?}\nextra: {extra:#?}"
    );
    assert_eq!(TABLE.len(), 461, "a row is there twice");
}

/// Every bitmask immediate by its fields `N:immr:imms`, made from what it means:
/// an element of 2, 4, ... or 64 bits has a run of ones at the bottom, is rotated
/// to the right, and fills 64 bits. `None` is a reserved one.
static BITMASKS: LazyLock<Vec<Option<u64>>> = LazyLock::new(|| {
    let mut all = vec![None; 1 << 13];
    for size in [2, 4, 8, 16, 32, 64] {
        // As the table in the Arm manual has them: 0xxxxx for 32 bits, 10xxxx
        // for 16, 110xxx for 8 and so on; 64 bits have N set.
        let (n, prefix) = match size {
            64 => (1, 0),
            _ => (0, 64 - 2 * size),
        };
        for ones in 1..size {
            for rotation in 0..64 {
                let is_one = |i: &usize| (i + rotation) % size < ones;
                let value = (0..64).filter(is_one).map(|i| 1u64 << i).sum();
                let fields = n << 12 | rotation << 6 | prefix | (ones - 1);
                assert_eq!(all[fields].replace(value), None);
            }
        }
    }
    all
});

#[test]
fn bitmask_immediates() {
    let distinct: HashSet<u64> = BITMASKS.iter().flatten().copied().collect();
    assert_eq!(distinct.len(), 5334);
    let and_w = |fields: usize| 0x1200_0000 | (fields as u32) << 10;
    let and_x = |fields: usize| 0x9200_0000 | (fields as u32) << 10;
    for (fields, &expected) in BITMASKS.iter().enumerate() {
        let imm = |raw| Inst::decode(raw).map(|inst| inst.imm);
        assert_eq!(imm(and_x(fields)), expected, "{fields:#x}");
        let low = expected.filter(|_| fields >> 12 == 0);
        let low = low.map(|value| value & 0xffff_ffff);
        assert_eq!(imm(and_w(fields)), low, "{fields:#x}");
    }
}

/// Words of an encoding that Arm's data allows and the decoder refuses, because
/// the manual says so elsewhere.
struct Refusal {
    reason: &'static str,
    /// Which encodings it is about, by a part of their names.
    names: &'static [&'static str],
    refuses: fn(u32) -> bool,
}

const REFUSALS: &[Refusal] = &[
    Refusal {
        reason: "UNDEFINED outside Debug state",
        names: &["DCPS", "DRPS", "UDF_"],
        refuses: |_| true,
    },
    Refusal {
        reason: "reserved bitmask immediate",
        names: &["_log_imm"],
        refuses: |raw| BITMASKS[field(raw, 22, 10) as usize].is_none(),
    },
    Refusal {
        reason: "shift amount above 31 for 32 bits",
        names: &["_32_log_shift", "_32_addsub_shift"],
        refuses: |raw| field(raw, 15, 15) == 1,
    },
    Refusal {
        reason: "bit position above 31 for 32 bits",
        names: &["_32M_bitfield"],
        refuses: |raw| field(raw, 21, 21) == 1 || field(raw, 15, 15) == 1,
    },
    Refusal {
        reason: "addition or subtraction with ROR",
        names: &["_addsub_shift"],
        refuses: |raw| field(raw, 23, 22) == 3,
    },
    Refusal {
        reason: "extended register shifted by more than 4",
        names: &["_addsub_ext"],
        refuses: |raw| field(raw, 12, 10) > 4,
    },
    Refusal {
        reason: "register offset of 8 or 16 bits",
        names: &["_ldst_regoff"],
        refuses: |raw| field(raw, 14, 14) == 0,
    },
    Refusal {
        reason: "CASP with an odd register",
        names: &["_comswappr"],
        refuses: |raw| field(raw, 0, 0) == 1 || field(raw, 16, 16) == 1,
    },
];

/// The encodings that may match words with the same top 11 bits, and for each the
/// refusals that are about it.
type Index = Vec<Vec<(&'static Encoding, Vec<&'static Refusal>)>>;

fn index() -> Index {
    const LOW: u32 = (1 << 21) - 1;
    let refusals = |encoding: &Encoding| {
        let about = |refusal: &&Refusal| {
            let mut names = refusal.names.iter();
            names.any(|name| encoding.name.contains(name))
        };
        REFUSALS.iter().filter(about).collect()
    };
    (0..1u32 << 11)
        .map(|top| {
            ENCODINGS
                .iter()
                .filter(|e| (top << 21 ^ e.bits) & e.mask & !LOW == 0)
                .map(|e| (e, refusals(e)))
                .collect()
        })
        .collect()
}

#[test]
#[ignore = "takes long without --release"]
fn every_word_decodes_as_arm_says() {
    let index = &index();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    // Counts the words for each reason to refuse one, in one of `threads` parts.
    let check = |first: usize| {
        let mut refused = BTreeMap::new();
        for (top, encodings) in index.iter().enumerate().skip(first).step_by(threads) {
            for low in 0..1 << 21 {
                let raw = (top as u32) << 21 | low;
                let ours = Inst::decode(raw).is_some();
                let mut encodings = encodings.iter();
                let Some((_, refusals)) = encodings.find(|(encoding, _)| encoding.matches(raw))
                else {
                    // RPRFM is an encoding of its own in Arm's data, of a feature that
                    // LeMU does not have. Without it the word is a hint that does
                    // nothing, so it has to decode as the prefetch around it.
                    let is_range = raw & 0xffe0_4c18 == 0xf8a0_4818;
                    assert_eq!(ours, is_range, "{raw:#010x}");
                    continue;
                };
                let reason = refusals.iter().find(|refusal| (refusal.refuses)(raw));
                assert_eq!(ours, reason.is_none(), "{raw:#010x}");
                if let Some(refusal) = reason {
                    *refused.entry(refusal.reason).or_insert(0u32) += 1;
                }
            }
        }
        refused
    };
    let refused = std::thread::scope(|scope| {
        let check = &check;
        let parts: Vec<_> = (0..threads)
            .map(|first| scope.spawn(move || check(first)))
            .collect();
        let mut all = BTreeMap::new();
        for part in parts {
            for (reason, count) in part.join().unwrap() {
                *all.entry(reason).or_insert(0) += count;
            }
        }
        all
    });
    println!("{refused:#?}");
    assert_eq!(refused.len(), REFUSALS.len(), "a refusal is never needed");
}
