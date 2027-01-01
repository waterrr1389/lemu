//! Checks the AArch64 decoder and disassembler against Arm's list of encodings,
//! GNU objdump and llvm-mc.

use lemu::aarch64::{
    disassemble,
    inst::{Format, Inst, TABLE},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
    process::Command,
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
    /// The row of this other encoding covers it. It does the same, except that loads and
    /// stores of structures differ in what is added to the base.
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
    ("STR_BL_ldst_regoff", Without::Inside("STR_B_ldst_regoff")),
    ("LDR_BL_ldst_regoff", Without::Inside("LDR_B_ldst_regoff")),
    // Behind a structure they add its size to the base, where the others add a register.
    ("ST4_asisdlsep_I4_i", Without::Inside("ST4_asisdlsep_R4_r")),
    (
        "ST1_asisdlsep_I4_i4",
        Without::Inside("ST1_asisdlsep_R4_r4"),
    ),
    ("ST3_asisdlsep_I3_i", Without::Inside("ST3_asisdlsep_R3_r")),
    (
        "ST1_asisdlsep_I3_i3",
        Without::Inside("ST1_asisdlsep_R3_r3"),
    ),
    (
        "ST1_asisdlsep_I1_i1",
        Without::Inside("ST1_asisdlsep_R1_r1"),
    ),
    ("ST2_asisdlsep_I2_i", Without::Inside("ST2_asisdlsep_R2_r")),
    (
        "ST1_asisdlsep_I2_i2",
        Without::Inside("ST1_asisdlsep_R2_r2"),
    ),
    ("LD4_asisdlsep_I4_i", Without::Inside("LD4_asisdlsep_R4_r")),
    (
        "LD1_asisdlsep_I4_i4",
        Without::Inside("LD1_asisdlsep_R4_r4"),
    ),
    ("LD3_asisdlsep_I3_i", Without::Inside("LD3_asisdlsep_R3_r")),
    (
        "LD1_asisdlsep_I3_i3",
        Without::Inside("LD1_asisdlsep_R3_r3"),
    ),
    (
        "LD1_asisdlsep_I1_i1",
        Without::Inside("LD1_asisdlsep_R1_r1"),
    ),
    ("LD2_asisdlsep_I2_i", Without::Inside("LD2_asisdlsep_R2_r")),
    (
        "LD1_asisdlsep_I2_i2",
        Without::Inside("LD1_asisdlsep_R2_r2"),
    ),
    (
        "ST1_asisdlsop_B1_i1b",
        Without::Inside("ST1_asisdlsop_BX1_r1b"),
    ),
    (
        "ST3_asisdlsop_B3_i3b",
        Without::Inside("ST3_asisdlsop_BX3_r3b"),
    ),
    (
        "ST1_asisdlsop_H1_i1h",
        Without::Inside("ST1_asisdlsop_HX1_r1h"),
    ),
    (
        "ST3_asisdlsop_H3_i3h",
        Without::Inside("ST3_asisdlsop_HX3_r3h"),
    ),
    (
        "ST1_asisdlsop_S1_i1s",
        Without::Inside("ST1_asisdlsop_SX1_r1s"),
    ),
    (
        "ST1_asisdlsop_D1_i1d",
        Without::Inside("ST1_asisdlsop_DX1_r1d"),
    ),
    (
        "ST3_asisdlsop_S3_i3s",
        Without::Inside("ST3_asisdlsop_SX3_r3s"),
    ),
    (
        "ST3_asisdlsop_D3_i3d",
        Without::Inside("ST3_asisdlsop_DX3_r3d"),
    ),
    (
        "ST2_asisdlsop_B2_i2b",
        Without::Inside("ST2_asisdlsop_BX2_r2b"),
    ),
    (
        "ST4_asisdlsop_B4_i4b",
        Without::Inside("ST4_asisdlsop_BX4_r4b"),
    ),
    (
        "ST2_asisdlsop_H2_i2h",
        Without::Inside("ST2_asisdlsop_HX2_r2h"),
    ),
    (
        "ST4_asisdlsop_H4_i4h",
        Without::Inside("ST4_asisdlsop_HX4_r4h"),
    ),
    (
        "ST2_asisdlsop_S2_i2s",
        Without::Inside("ST2_asisdlsop_SX2_r2s"),
    ),
    (
        "ST2_asisdlsop_D2_i2d",
        Without::Inside("ST2_asisdlsop_DX2_r2d"),
    ),
    (
        "ST4_asisdlsop_S4_i4s",
        Without::Inside("ST4_asisdlsop_SX4_r4s"),
    ),
    (
        "ST4_asisdlsop_D4_i4d",
        Without::Inside("ST4_asisdlsop_DX4_r4d"),
    ),
    (
        "LD1_asisdlsop_B1_i1b",
        Without::Inside("LD1_asisdlsop_BX1_r1b"),
    ),
    (
        "LD3_asisdlsop_B3_i3b",
        Without::Inside("LD3_asisdlsop_BX3_r3b"),
    ),
    (
        "LD1_asisdlsop_H1_i1h",
        Without::Inside("LD1_asisdlsop_HX1_r1h"),
    ),
    (
        "LD3_asisdlsop_H3_i3h",
        Without::Inside("LD3_asisdlsop_HX3_r3h"),
    ),
    (
        "LD1_asisdlsop_S1_i1s",
        Without::Inside("LD1_asisdlsop_SX1_r1s"),
    ),
    (
        "LD1_asisdlsop_D1_i1d",
        Without::Inside("LD1_asisdlsop_DX1_r1d"),
    ),
    (
        "LD3_asisdlsop_S3_i3s",
        Without::Inside("LD3_asisdlsop_SX3_r3s"),
    ),
    (
        "LD3_asisdlsop_D3_i3d",
        Without::Inside("LD3_asisdlsop_DX3_r3d"),
    ),
    (
        "LD1R_asisdlsop_R1_i",
        Without::Inside("LD1R_asisdlsop_RX1_r"),
    ),
    (
        "LD3R_asisdlsop_R3_i",
        Without::Inside("LD3R_asisdlsop_RX3_r"),
    ),
    (
        "LD2_asisdlsop_B2_i2b",
        Without::Inside("LD2_asisdlsop_BX2_r2b"),
    ),
    (
        "LD4_asisdlsop_B4_i4b",
        Without::Inside("LD4_asisdlsop_BX4_r4b"),
    ),
    (
        "LD2_asisdlsop_H2_i2h",
        Without::Inside("LD2_asisdlsop_HX2_r2h"),
    ),
    (
        "LD4_asisdlsop_H4_i4h",
        Without::Inside("LD4_asisdlsop_HX4_r4h"),
    ),
    (
        "LD2_asisdlsop_S2_i2s",
        Without::Inside("LD2_asisdlsop_SX2_r2s"),
    ),
    (
        "LD2_asisdlsop_D2_i2d",
        Without::Inside("LD2_asisdlsop_DX2_r2d"),
    ),
    (
        "LD4_asisdlsop_S4_i4s",
        Without::Inside("LD4_asisdlsop_SX4_r4s"),
    ),
    (
        "LD4_asisdlsop_D4_i4d",
        Without::Inside("LD4_asisdlsop_DX4_r4d"),
    ),
    (
        "LD2R_asisdlsop_R2_i",
        Without::Inside("LD2R_asisdlsop_RX2_r"),
    ),
    (
        "LD4R_asisdlsop_R4_i",
        Without::Inside("LD4R_asisdlsop_RX4_r"),
    ),
    ("DCPS1_DC_exception", Without::Undefined),
    ("DCPS2_DC_exception", Without::Undefined),
    ("DCPS3_DC_exception", Without::Undefined),
    ("DRPS_64E_branch_reg", Without::Undefined),
    ("UDF_only_perm_undef", Without::Undefined),
];

#[test]
fn the_table_has_the_encodings_of_arm() {
    assert_eq!(ENCODINGS.len(), 1215);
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
    assert_eq!(TABLE.len(), 1147, "a row is there twice");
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
    /// Which encodings it is about, by how their names begin, or end if that is with `_`.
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
    // `decode_ld2_advsimd_mult_aarch64_instrs_memory_vector_multiple_no_wb` and its kin
    // in Arm's Sail model.
    Refusal {
        reason: "structure of several registers with one lane of 64 bits in each",
        names: &[
            "LD2_asisdlse",
            "LD3_asisdlse",
            "LD4_asisdlse",
            "ST2_asisdlse",
            "ST3_asisdlse",
            "ST4_asisdlse",
        ],
        refuses: |raw| field(raw, 30, 30) == 0 && field(raw, 11, 10) == 3,
    },
    // `decode_scvtf_float_fix_aarch64_instrs_float_convert_fix` and its kin in the same.
    Refusal {
        reason: "binary point below an integer of 32 bits",
        names: &[
            "SCVTF_S32_float2fix",
            "SCVTF_D32_float2fix",
            "UCVTF_S32_float2fix",
            "UCVTF_D32_float2fix",
            "_32S_float2fix",
            "_32D_float2fix",
        ],
        refuses: |raw| field(raw, 15, 15) == 0,
    },
    // `decode_add_advsimd_aarch64_instrs_vector_arithmetic_binary_uniform_add_wrapping_single_simd`
    // and its kin in the same.
    Refusal {
        reason: "a lane of 64 bits in a vector of 64",
        names: &[
            "ADD_asimdsame_only",
            "SUB_asimdsame_only",
            "ADDP_asimdsame_only",
            "CMEQ_asimdsame_only",
            "CMGE_asimdsame_only",
            "CMGT_asimdsame_only",
            "CMHI_asimdsame_only",
            "CMHS_asimdsame_only",
            "CMTST_asimdsame_only",
            "SSHL_asimdsame_only",
            "USHL_asimdsame_only",
            "SRSHL_asimdsame_only",
            "URSHL_asimdsame_only",
            "SQSHL_asimdsame_only",
            "UQSHL_asimdsame_only",
            "SQRSHL_asimdsame_only",
            "UQRSHL_asimdsame_only",
            "SQADD_asimdsame_only",
            "UQADD_asimdsame_only",
            "SQSUB_asimdsame_only",
            "UQSUB_asimdsame_only",
            "UZP1_asimdperm_only",
            "UZP2_asimdperm_only",
            "TRN1_asimdperm_only",
            "TRN2_asimdperm_only",
            "ZIP1_asimdperm_only",
            "ZIP2_asimdperm_only",
            "CMEQ_asimdmisc_Z",
            "CMGE_asimdmisc_Z",
            "CMGT_asimdmisc_Z",
            "CMLE_asimdmisc_Z",
            "CMLT_asimdmisc_Z",
            "SUQADD_asimdmisc_R",
            "USQADD_asimdmisc_R",
            "SQABS_asimdmisc_R",
            "SQNEG_asimdmisc_R",
            "ABS_asimdmisc_R",
            "NEG_asimdmisc_R",
        ],
        refuses: |raw| field(raw, 30, 30) == 0 && field(raw, 23, 22) == 3,
    },
    // `decode_dup_advsimd_elt_…` and `decode_dup_advsimd_gen_…`.
    Refusal {
        reason: "a lane of 64 bits in a vector of 64, by its number",
        names: &["DUP_asimdins_DV_v", "DUP_asimdins_DR_r"],
        refuses: |raw| field(raw, 30, 30) == 0 && field(raw, 19, 16) == 8,
    },
    // `decode_smax_advsimd_…`, `decode_xtn_advsimd_…`, `decode_addv_advsimd_…`,
    // `decode_saddl_advsimd_…`, `decode_addhn_advsimd_…` and their kin.
    Refusal {
        reason: "lanes of 64 bits that the operation does not have",
        names: &[
            "SHADD_asimdsame_only",
            "UHADD_asimdsame_only",
            "SRHADD_asimdsame_only",
            "URHADD_asimdsame_only",
            "SHSUB_asimdsame_only",
            "UHSUB_asimdsame_only",
            "SMAX_asimdsame_only",
            "UMAX_asimdsame_only",
            "SMIN_asimdsame_only",
            "UMIN_asimdsame_only",
            "SABD_asimdsame_only",
            "UABD_asimdsame_only",
            "SABA_asimdsame_only",
            "UABA_asimdsame_only",
            "SMAXP_asimdsame_only",
            "UMAXP_asimdsame_only",
            "SMINP_asimdsame_only",
            "UMINP_asimdsame_only",
            "MUL_asimdsame_only",
            "MLA_asimdsame_only",
            "MLS_asimdsame_only",
            "SADDLP_asimdmisc_P",
            "UADDLP_asimdmisc_P",
            "SADALP_asimdmisc_P",
            "UADALP_asimdmisc_P",
            "CLS_asimdmisc_R",
            "CLZ_asimdmisc_R",
            "REV64_asimdmisc_R",
            "XTN_asimdmisc_N",
            "SQXTN_asimdmisc_N",
            "UQXTN_asimdmisc_N",
            "SQXTUN_asimdmisc_N",
            "SHLL_asimdmisc_S",
            "SQXTN_asisdmisc_N",
            "UQXTN_asisdmisc_N",
            "SQXTUN_asisdmisc_N",
            "ADDV_asimdall_only",
            "SADDLV_asimdall_only",
            "UADDLV_asimdall_only",
            "SMAXV_asimdall_only",
            "SMINV_asimdall_only",
            "UMAXV_asimdall_only",
            "UMINV_asimdall_only",
            "SADDL_asimddiff_L",
            "UADDL_asimddiff_L",
            "SADDW_asimddiff_W",
            "UADDW_asimddiff_W",
            "SSUBL_asimddiff_L",
            "USUBL_asimddiff_L",
            "SSUBW_asimddiff_W",
            "USUBW_asimddiff_W",
            "ADDHN_asimddiff_N",
            "RADDHN_asimddiff_N",
            "SUBHN_asimddiff_N",
            "RSUBHN_asimddiff_N",
            "SABAL_asimddiff_L",
            "UABAL_asimddiff_L",
            "SABDL_asimddiff_L",
            "UABDL_asimddiff_L",
            "SMLAL_asimddiff_L",
            "UMLAL_asimddiff_L",
            "SMLSL_asimddiff_L",
            "UMLSL_asimddiff_L",
            "SMULL_asimddiff_L",
            "UMULL_asimddiff_L",
        ],
        refuses: |raw| field(raw, 23, 22) == 3,
    },
    // `decode_sqdmulh_advsimd_vec_…`, `decode_sqdmull_advsimd_vec_…`,
    // `decode_mul_advsimd_elt_…` and their kin.
    Refusal {
        reason: "a multiplication of lanes that are neither 16 nor 32 bits",
        names: &[
            "SQDMULH_asimdsame_only",
            "SQRDMULH_asimdsame_only",
            "SQDMULH_asisdsame_only",
            "SQRDMULH_asisdsame_only",
            "SQDMULL_asimddiff_L",
            "SQDMLAL_asimddiff_L",
            "SQDMLSL_asimddiff_L",
            "_asisddiff_only",
            "_asimdelem_L",
            "_asimdelem_R",
            "_asisdelem_L",
            "_asisdelem_R",
        ],
        refuses: |raw| matches!(field(raw, 23, 22), 0 | 3),
    },
    // `decode_cnt_advsimd_…`, `decode_rev16_advsimd_…`, `decode_pmul_advsimd_…` and
    // `decode_pmull_advsimd_…`, where a product of 64 bits each is FEAT_PMULL.
    Refusal {
        reason: "lanes of more than a byte",
        names: &[
            "CNT_asimdmisc_R",
            "REV16_asimdmisc_R",
            "PMUL_asimdsame_only",
            "PMULL_asimddiff_L",
        ],
        refuses: |raw| field(raw, 23, 22) != 0,
    },
    // `decode_rev32_advsimd_…`.
    Refusal {
        reason: "lanes that are not a part of 32 bits",
        names: &["REV32_asimdmisc_R"],
        refuses: |raw| field(raw, 23, 22) >= 2,
    },
    // `decode_urecpe_advsimd_…` and `decode_ursqrte_advsimd_…`.
    Refusal {
        reason: "an estimate of an integer that has not 32 bits",
        names: &["URECPE_asimdmisc_R", "URSQRTE_asimdmisc_R"],
        refuses: |raw| field(raw, 22, 22) == 1,
    },
    // `decode_addv_advsimd_…` and its kin.
    Refusal {
        reason: "two lanes of 32 bits made one",
        names: &[
            "ADDV_asimdall_only",
            "SADDLV_asimdall_only",
            "UADDLV_asimdall_only",
            "SMAXV_asimdall_only",
            "SMINV_asimdall_only",
            "UMAXV_asimdall_only",
            "UMINV_asimdall_only",
        ],
        refuses: |raw| field(raw, 30, 30) == 0 && field(raw, 23, 22) == 2,
    },
    // `decode_ext_advsimd_…`.
    Refusal {
        reason: "bytes from the unused half of a register",
        names: &["EXT_asimdext_only"],
        refuses: |raw| field(raw, 30, 30) == 0 && field(raw, 14, 14) == 1,
    },
    // `decode_dup_advsimd_elt_…`, `decode_ins_advsimd_gen_…`, `decode_smov_advsimd_…` and
    // `decode_umov_advsimd_…`. The next two are from the last ones.
    Refusal {
        reason: "a lane without a size",
        names: &[
            "DUP_asimdins_DV_v",
            "DUP_asimdins_DR_r",
            "SMOV_asimdins_W_w",
            "UMOV_asimdins_W_w",
            "INS_asimdins_IR_r",
            "SMOV_asimdins_X_x",
            "INS_asimdins_IV_v",
            "DUP_asisdone_only",
        ],
        refuses: |raw| field(raw, 19, 16) == 0,
    },
    Refusal {
        reason: "a lane of 32 or 64 bits with a sign for 32 bits",
        names: &["SMOV_asimdins_W_w"],
        refuses: |raw| field(raw, 16, 16) == 0 && field(raw, 17, 17) == 0,
    },
    Refusal {
        reason: "a lane of 64 bits for 32 bits, or with a sign for 64",
        names: &["SMOV_asimdins_X_x", "UMOV_asimdins_W_w"],
        refuses: |raw| field(raw, 19, 16) == 8,
    },
    // `decode_sshr_advsimd_…_simd`, `decode_scvtf_advsimd_fix_…_simd` and their kin.
    Refusal {
        reason: "a shift or a conversion with fixed point of a lane of 64 bits in a vector of 64",
        names: &["_asimdshf_R", "_asimdshf_C"],
        refuses: |raw| field(raw, 22, 22) == 1 && field(raw, 30, 30) == 0,
    },
    // `decode_shrn_advsimd_…`, `decode_sshll_advsimd_…` and their kin.
    Refusal {
        reason: "a shift between lanes of 64 bits and larger ones",
        names: &["_asimdshf_N", "_asimdshf_L", "_asisdshf_N"],
        refuses: |raw| field(raw, 22, 22) == 1,
    },
    // `decode_scvtf_advsimd_fix_…` and its kin. With 16 bits it is FEAT_FP16.
    Refusal {
        reason: "a conversion with fixed point of lanes that have neither 32 nor 64 bits",
        names: &["_asimdshf_C", "_asisdshf_C"],
        refuses: |raw| field(raw, 22, 21) == 0,
    },
    // `decode_fadd_advsimd_…_fp`, `decode_fabs_advsimd_…`, `decode_fmla_advsimd_elt_…_fp_simd`
    // and their kin.
    Refusal {
        reason: "a number of 64 bits in a vector of 64",
        names: &[
            "FMAXNM_asimdsame_only",
            "FMLA_asimdsame_only",
            "FADD_asimdsame_only",
            "FMULX_asimdsame_only",
            "FCMEQ_asimdsame_only",
            "FMAX_asimdsame_only",
            "FRECPS_asimdsame_only",
            "FMINNM_asimdsame_only",
            "FMLS_asimdsame_only",
            "FSUB_asimdsame_only",
            "FMIN_asimdsame_only",
            "FRSQRTS_asimdsame_only",
            "FMAXNMP_asimdsame_only",
            "FADDP_asimdsame_only",
            "FMUL_asimdsame_only",
            "FCMGE_asimdsame_only",
            "FACGE_asimdsame_only",
            "FMAXP_asimdsame_only",
            "FDIV_asimdsame_only",
            "FMINNMP_asimdsame_only",
            "FABD_asimdsame_only",
            "FCMGT_asimdsame_only",
            "FACGT_asimdsame_only",
            "FMINP_asimdsame_only",
            "FRINTN_asimdmisc_R",
            "FRINTM_asimdmisc_R",
            "FCVTNS_asimdmisc_R",
            "FCVTMS_asimdmisc_R",
            "FCVTAS_asimdmisc_R",
            "SCVTF_asimdmisc_R",
            "FCMGT_asimdmisc_FZ",
            "FCMEQ_asimdmisc_FZ",
            "FCMLT_asimdmisc_FZ",
            "FABS_asimdmisc_R",
            "FRINTP_asimdmisc_R",
            "FRINTZ_asimdmisc_R",
            "FCVTPS_asimdmisc_R",
            "FCVTZS_asimdmisc_R",
            "FRECPE_asimdmisc_R",
            "FRINTA_asimdmisc_R",
            "FRINTX_asimdmisc_R",
            "FCVTNU_asimdmisc_R",
            "FCVTMU_asimdmisc_R",
            "FCVTAU_asimdmisc_R",
            "UCVTF_asimdmisc_R",
            "FCMGE_asimdmisc_FZ",
            "FCMLE_asimdmisc_FZ",
            "FNEG_asimdmisc_R",
            "FRINTI_asimdmisc_R",
            "FCVTPU_asimdmisc_R",
            "FCVTZU_asimdmisc_R",
            "FRSQRTE_asimdmisc_R",
            "FSQRT_asimdmisc_R",
            "FMLA_asimdelem_R_SD",
            "FMLS_asimdelem_R_SD",
            "FMUL_asimdelem_R_SD",
            "FMULX_asimdelem_R_SD",
        ],
        refuses: |raw| field(raw, 30, 30) == 0 && field(raw, 22, 22) == 1,
    },
    // `decode_fmla_advsimd_elt_…_fp_sisd` and `…_fp_simd`, and their kin.
    Refusal {
        reason: "the number of an element of 64 bits with a bit too many",
        names: &["_asimdelem_R_SD", "_asisdelem_R_SD"],
        refuses: |raw| field(raw, 22, 21) == 3,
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
            names.any(|name| match name.starts_with('_') {
                true => encoding.name.ends_with(name),
                false => encoding.name.starts_with(name),
            })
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

const BASE: u64 = 0x8000_0000;
const RANDOM_WORDS: usize = 100_000;
const WORDS_PER_ROW: usize = 300;

/// Words of every row with varied fields, words with everything that has a name
/// of its own, and random ones.
fn words() -> Vec<u32> {
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 16) as u32
    };
    let mut all = vec![];
    for row in TABLE {
        for _ in 0..WORDS_PER_ROW {
            let mut raw = random();
            // Aliases depend on registers that are 31, on numbers that are 0 and
            // on two registers that are the same.
            for low in [0, 5, 10, 16] {
                match random() % 4 {
                    0 => raw &= !(31 << low),
                    1 => raw |= 31 << low,
                    _ => {}
                }
            }
            if random() % 4 == 0 {
                raw = raw & !(31 << 16) | field(raw, 9, 5) << 16;
            }
            all.push(raw & !row.mask | row.bits);
        }
        // Few enough numbers to have them all: positions of a bit field, bitmask
        // immediates, conditions, hints, barriers, system registers, immediates of `FMOV`
        // and `MOVI`, places of a binary point and of lanes, distances of a shift.
        let numbers = match row.format {
            Format::Bitfield => 10..=21,
            // The only one with an alias that depends on the number.
            Format::Bitmask if row.name == "orr" => 10..=22,
            Format::Select => 12..=15,
            Format::BranchIf => 0..=3,
            Format::FloatImmediate => 13..=20,
            Format::FixedPoint => 10..=15,
            Format::FromLane | Format::ToLanes | Format::ToLane => 16..=20,
            // Two lanes.
            Format::LaneToLane => 11..=20,
            Format::BytesExtract => 11..=14,
            // The number and its shift, with fixed bits between them.
            Format::LanesImmediate | Format::LanesNumber => 5..=18,
            Format::LanesShift => 16..=22,
            Format::Hint
            | Format::Domain
            | Format::Optional
            | Format::State
            | Format::System
            | Format::SystemResult
            | Format::ReadControl
            | Format::WriteControl => 5..=19,
            _ => continue,
        };
        let largest = field(u32::MAX, *numbers.end(), *numbers.start());
        let mask = largest << numbers.start();
        // The name of a shift can depend on the half of a register, which is bit 30.
        let has_halves = row.format == Format::LanesShift && row.mask >> 30 & 1 == 0;
        let halves = if has_halves { &[0, 1 << 30][..] } else { &[0] };
        let starts = halves.iter().flat_map(|half| [half | 31, half | 3]);
        for start in starts {
            for number in 0..=largest {
                let register = start & 31;
                let raw = start | register << 5 | register << 16;
                let raw = raw & !mask | number << numbers.start();
                if (raw ^ row.bits) & row.mask & mask == 0 {
                    all.push(raw & !row.mask | row.bits);
                }
            }
        }
    }
    all.extend((0..RANDOM_WORDS).map(|_| random()));
    all
}

/// Runs a disassembler and returns what it writes to its output and its errors.
fn run(command: &mut Command) -> (String, String) {
    let output = command.output().expect("the disassembler is installed");
    assert!(output.status.success(), "{command:?}");
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr))
}

/// What GNU objdump writes for each word, without its comments.
fn objdump(words: &[u32], dir: &Path) -> Vec<String> {
    let file = dir.join("words.bin");
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    std::fs::write(&file, bytes).unwrap();
    let (listing, _) = run(Command::new("aarch64-linux-gnu-objdump")
        .args(["-D", "-z", "-b", "binary", "-m", "aarch64"])
        .arg(format!("--adjust-vma={BASE:#x}"))
        .arg(&file));
    let lines = listing.lines().filter_map(|line| {
        let mut parts = line.trim_start().splitn(3, '\t');
        let address = u64::from_str_radix(parts.next()?.strip_suffix(':')?, 16).ok()?;
        let raw = u32::from_str_radix(parts.next()?.trim(), 16).ok()?;
        let text = parts.next()?.replace('\t', " ");
        let text = text.split_once("//").map_or(&*text, |(text, _)| text);
        Some((address, raw, text.trim().to_owned()))
    });
    let lines: Vec<_> = lines.collect();
    assert_eq!(lines.len(), words.len());
    let checked = lines.into_iter().zip(words).enumerate();
    checked
        .map(|(i, ((address, raw, text), &word))| {
            assert_eq!((address, raw), (BASE + i as u64 * 4, word));
            text
        })
        .collect()
}

/// What llvm-mc writes for each of `count` words in a file if it is an
/// instruction with these features.
fn llvm(file: &Path, count: usize, features: &str) -> Vec<Option<String>> {
    let (listing, errors) = run(Command::new("llvm-mc")
        .args(["--disassemble", "--triple=aarch64"])
        .arg(format!("--mattr={features}"))
        .arg(file));
    let mut known = vec![true; count];
    let refused = |line: &&str| line.contains("invalid instruction encoding");
    for error in errors.lines().filter(refused) {
        let place = error.strip_prefix(file.to_str().unwrap()).unwrap();
        let line: usize = place.split(':').nth(1).unwrap().parse().unwrap();
        known[line - 1] = false;
    }
    // One line for each instruction, after a directive.
    let mut written = listing
        .lines()
        .map(|line| line.split_once("//").map_or(line, |(text, _)| text))
        .map(|line| line.trim().replace('\t', " "))
        .filter(|line| !line.is_empty() && line != ".text");
    let texts = known
        .iter()
        .map(|&known| known.then(|| written.next().unwrap()))
        .collect();
    assert_eq!(written.next(), None);
    texts
}

/// One word, and what each disassembler makes of it.
struct Case {
    raw: u32,
    ours: Option<String>,
    objdump: Option<String>,
    /// With the features that LeMU has.
    llvm: Option<String>,
    /// Whether llvm-mc knows it as an instruction of any feature.
    llvm_all: bool,
}

/// Whether a disassembler gives a text that starts like this.
fn starts(text: &Option<String>, start: &str) -> bool {
    text.as_ref().is_some_and(|text| text.starts_with(start))
}

/// A difference that is right as it is.
struct Rule {
    reason: &'static str,
    allows: fn(&Case) -> bool,
}

/// Instructions of extensions that llvm-mc does not know, or refuses with these
/// operands, by the start of their names. LeMU has no name that starts like this.
#[rustfmt::skip]
const ONLY_IN_OBJDUMP: &[&str] = &[
    // FEAT_LS64 and its variants
    "ld64b", "st64b",
    // FEAT_LRCPC3
    "ldiapp", "stilp",
    // FEAT_LSE128
    "ldclrp", "ldsetp", "swpp",
    // FEAT_THE
    "rcw",
    // FEAT_MOPS_GO
    "setgo",
    // FEAT_TME
    "tcancel",
];

/// The system registers of LeMU's machine, which are to be called by name.
const SYSTEM_REGISTERS: &str = "
    midr_el1 mpidr_el1 revidr_el1 id_aa64pfr0_el1 id_aa64pfr1_el1 id_aa64isar0_el1
    id_aa64isar1_el1 id_aa64isar2_el1 id_aa64mmfr0_el1 id_aa64mmfr1_el1 id_aa64mmfr2_el1
    dbgbvr0_el1 dbgbcr0_el1 dbgwvr0_el1 dbgwcr0_el1 dbgbvr1_el1 dbgbcr1_el1 dbgwvr1_el1 dbgwcr1_el1
    id_aa64dfr0_el1 mdscr_el1 oslar_el1 oslsr_el1 osdlr_el1 sctlr_el1 actlr_el1 amair_el1
    icc_pmr_el1 afsr0_el1 afsr1_el1 cpacr_el1 ttbr0_el1 ttbr1_el1 tcr_el1 mair_el1 vbar_el1 esr_el1
    far_el1 elr_el1 spsr_el1 par_el1 sp_el0 spsel currentel daif nzcv isr_el1
    icc_iar0_el1 icc_eoir0_el1 icc_hppir0_el1 icc_bpr0_el1 icc_ap0r0_el1 icc_ap1r0_el1
    icc_dir_el1 icc_rpr_el1 icc_sgi1r_el1 icc_asgi1r_el1 icc_sgi0r_el1 icc_iar1_el1
    icc_eoir1_el1 icc_hppir1_el1 icc_bpr1_el1 icc_ctlr_el1 icc_sre_el1 icc_igrpen0_el1
    icc_igrpen1_el1
    contextidr_el1 tpidr_el1 tpidr_el0 tpidrro_el0 ctr_el0 dczid_el0 clidr_el1 ccsidr_el1
    csselr_el1 cntfrq_el0 cntpct_el0 cntvct_el0 cntp_tval_el0 cntp_ctl_el0 cntp_cval_el0
    cntv_tval_el0 cntv_ctl_el0 cntv_cval_el0 cntkctl_el1 fpcr fpsr";

/// Whether a word is in one of the groups for floating point and Advanced SIMD:
/// computations, or loads and stores.
fn is_for_vectors(raw: u32) -> bool {
    let group = field(raw, 28, 25);
    group & 0b0111 == 0b0111 || group & 0b0101 == 0b0100 && field(raw, 26, 26) == 1
}

const RULES: &[Rule] = &[
    Rule {
        reason: "UDF, DCPS and DRPS, which have no row because they are UNDEFINED",
        allows: |case| {
            let undefined = |e: &Encoding| {
                let mut without = WITHOUT_ROW.iter();
                without.any(|(name, why)| e.name == *name && matches!(why, Without::Undefined))
            };
            let mut encodings = ENCODINGS.iter();
            case.ours.is_none() && encodings.any(|e| e.matches(case.raw) && undefined(e))
        },
    },
    Rule {
        reason: "op0 = 0 in the space of MSR and MRS: both others write any number there as \
                 a system register, where Arm has no instruction, or one of another feature",
        allows: |case| {
            case.ours.is_none()
                && case.raw & 0xffd8_0000 == 0xd500_0000
                && ENCODINGS.iter().all(|e| !e.matches(case.raw))
        },
    },
    Rule {
        reason: "SYSP, MRRS and MSRR of FEAT_D128, which llvm-mc knows without the feature",
        allows: |case| case.ours.is_none() && case.raw & 0xffc0_0000 == 0xd540_0000,
    },
    Rule {
        reason: "RPRFM of FEAT_RPRFM, which the others know without the feature: we write the \
                 prefetch that it is then, whose operation has no name",
        allows: |case| {
            starts(&case.ours, "prfm #")
                && starts(&case.objdump, "rprfm ")
                && starts(&case.llvm, "rprfm ")
        },
    },
    Rule {
        reason: "an instruction of a feature that LeMU does not have",
        allows: |case| case.ours.is_none() && case.llvm.is_none() && case.llvm_all,
    },
    Rule {
        reason: "floating point, SIMD, SVE or SME that only objdump takes for an instruction",
        allows: |case| {
            let scalable = matches!(field(case.raw, 28, 25), 0b0000 | 0b0010);
            let vectors = scalable || is_for_vectors(case.raw);
            case.ours.is_none() && case.llvm.is_none() && vectors
        },
    },
    Rule {
        reason: "an instruction of a feature that only objdump knows",
        allows: |case| {
            let mut names = ONLY_IN_OBJDUMP.iter();
            let theirs = case.objdump.as_deref().unwrap_or_default();
            // LDAPR and STLR with writeback, of FEAT_LRCPC3. The second has the name of
            // another instruction, so that these go by their bits.
            let writes_base = case.raw & 0x3fbf_fc00 == 0x1980_0800;
            case.ours.is_none()
                && case.llvm.is_none()
                && (writes_base || names.any(|name| theirs.starts_with(name)))
        },
    },
    Rule {
        reason: "LDAR with 0 in bits that should be 1, which processors ignore and objdump does \
                 not",
        allows: |case| {
            let ones = case.raw & 0x001f_7c00 == 0x001f_7c00;
            let ldar = case.raw & 0x3fe0_8000 == 0x08c0_8000;
            ldar && !ones && case.objdump.is_none() && case.ours.is_some() && case.llvm.is_some()
        },
    },
    Rule {
        reason: "LDPSW with a register twice, which is CONSTRAINED UNPREDICTABLE: objdump refuses \
                 it, though not LDP",
        allows: |case| {
            let register = |low| field(case.raw, low + 4, low);
            let (rt, rt2, rn) = (register(0), register(10), register(5));
            let writes_base = field(case.raw, 23, 23) == 1 && rn != 31;
            let twice = rt == rt2 || writes_base && (rn == rt || rn == rt2);
            let ldpsw = case.raw & 0xfe40_0000 == 0x6840_0000;
            ldpsw && twice && case.objdump.is_none() && case.ours.is_some() && case.llvm.is_some()
        },
    },
    Rule {
        reason: "ORR of a number to the stack pointer that MOVZ or MOVN could make for another \
                 register: Arm's rule for `mov` excludes it, and objdump does not",
        allows: |case| {
            let (Some(ours), Some(theirs)) = (&case.ours, &case.objdump) else {
                return false;
            };
            let as_mov = ours.replace("orr wsp, wzr, ", "mov wsp, ");
            let as_mov = as_mov.replace("orr sp, xzr, ", "mov sp, ");
            as_mov == *theirs && case.llvm == case.ours
        },
    },
    Rule {
        reason: "a part of PSTATE or an operation of SYS or SYSL of another feature, for which \
                 llvm-mc without the feature writes the numbers that we do",
        allows: |case| {
            let lower = |text: &Option<String>| text.as_ref().map(|text| text.to_lowercase());
            case.raw & 0xffd0_0000 == 0xd500_0000
                && case.ours.is_some()
                && case.objdump.is_some()
                && lower(&case.ours) == lower(&case.llvm)
        },
    },
    Rule {
        reason: "SMSTART and SMSTOP of FEAT_SME, which llvm-mc knows without the feature",
        allows: |case| {
            let svcr = case.raw & 0xffff_f0ff == 0xd503_407f;
            svcr && case.ours.is_some()
                && starts(&case.objdump, "smst")
                && starts(&case.llvm, "smst")
        },
    },
    Rule {
        reason: "SPSel with a number above 1, of which only the lowest bit counts: objdump does \
                 not write the name then, though llvm-mc does",
        allows: |case| {
            let number = field(case.raw, 11, 8);
            case.raw & 0xffff_f0ff == 0xd500_40bf
                && number > 1
                && case.ours == Some(format!("msr spsel, #{number:#x}"))
                && case.objdump == Some(format!("msr s0_0_c4_c{number}_5, xzr"))
                && case.llvm == Some(format!("msr SPSel, #{number}"))
        },
    },
    Rule {
        reason: "a system register that LeMU does not have, which we write as its number",
        allows: |case| {
            let (Some(ours), Some(theirs)) = (&case.ours, &case.objdump) else {
                return false;
            };
            let number = format!(
                "s{}_{}_c{}_c{}_{}",
                field(case.raw, 20, 19),
                field(case.raw, 18, 16),
                field(case.raw, 15, 12),
                field(case.raw, 11, 8),
                field(case.raw, 7, 5)
            );
            let Some((before, after)) = ours.split_once(&number) else {
                return false;
            };
            let name = theirs.strip_prefix(before);
            let name = name.and_then(|name| name.strip_suffix(after));
            name.is_some_and(|name| {
                field(case.raw, 31, 20) & 0xffd == 0xd51
                    && !SYSTEM_REGISTERS.split_whitespace().any(|ours| ours == name)
            })
        },
    },
];

/// Names that are written only when the fields of an instruction are right for them.
const ALIASES: &str = "
    mov mvn cmp cmn tst neg negs ngc ngcs asr lsl lsr ror sbfiz sbfx ubfiz ubfx bfi bfxil bfc
    sxtb sxth sxtw uxtb uxth cset csetm cinc cinv cneg mul mneg smull smnegl umull umnegl ret
    nop yield wfe wfi sev sevl csdb ssbb pssbb ic dc at tlbi
    stadd staddl staddb staddlh stclr steor stset stsmax stsmin stumax stumin
    sxtl sxtl2 uxtl uxtl2
    movz movn orr orn and sub subs sbc extr csinc csinv csneg madd msub smaddl umsubl hint sys
    ldadd ldaddal swp";

/// The registers of the CPU interface of a GICv3 (IHI 0069G, 12.2), which are too few
/// for random words to find each. A name is written where the register allows the access.
#[test]
#[ignore = "needs aarch64-linux-gnu-objdump"]
fn registers_of_a_gicv3_have_the_names_of_objdump() {
    // CRn, CRm and op2, and whether it can be read and written.
    let registers = [
        (4, 6, 0, true, true),
        (12, 8, 0, true, false),
        (12, 8, 1, false, true),
        (12, 8, 2, true, false),
        (12, 8, 3, true, true),
        (12, 8, 4, true, true),
        (12, 9, 0, true, true),
        (12, 11, 1, false, true),
        (12, 11, 3, true, false),
        (12, 11, 5, false, true),
        (12, 11, 6, false, true),
        (12, 11, 7, false, true),
        (12, 12, 0, true, false),
        (12, 12, 1, false, true),
        (12, 12, 2, true, false),
        (12, 12, 3, true, true),
        (12, 12, 4, true, true),
        (12, 12, 5, true, true),
        (12, 12, 6, true, true),
        (12, 12, 7, true, true),
    ];
    let mut words = vec![];
    for (i, (crn, crm, op2, reads, writes)) in (0..).zip(registers) {
        let register = crn << 12 | crm << 8 | op2 << 5 | i;
        words.extend(reads.then_some(0xd538_0000 | register));
        words.extend(writes.then_some(0xd518_0000 | register));
    }
    let count = |first: u32| words.iter().filter(|&word| word >> 20 == first).count();
    assert_eq!((count(0xd53), count(0xd51)), (14, 15));
    let dir = std::env::temp_dir().join(format!("lemu-gicv3-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let theirs = objdump(&words, &dir);
    std::fs::remove_dir_all(&dir).unwrap();
    for (raw, theirs) in words.into_iter().zip(theirs) {
        assert_eq!(disassemble(raw, BASE, |_| None).to_string(), theirs);
        assert!(
            theirs.contains(" icc_") || theirs.contains(", icc_"),
            "{theirs}"
        );
    }
}

#[test]
#[ignore = "needs aarch64-linux-gnu-objdump and llvm-mc"]
fn agrees_with_other_disassemblers() {
    let words = words();
    let dir = std::env::temp_dir().join(format!("lemu-aarch64-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("words.txt");
    let line = |word: &u32| {
        let [a, b, c, d] = word.to_le_bytes();
        format!("{a:#x} {b:#x} {c:#x} {d:#x}\n")
    };
    std::fs::write(&file, words.iter().map(line).collect::<String>()).unwrap();
    let (objdump, llvm_ours, llvm_all) = std::thread::scope(|scope| {
        let objdump = scope.spawn(|| objdump(&words, &dir));
        // Without EL3, llvm-mc refuses SMC.
        let features = "+crc,+lse,+el3,+fp-armv8,+neon";
        let ours = scope.spawn(|| llvm(&file, words.len(), features));
        let all = llvm(&file, words.len(), "+all");
        (objdump.join().unwrap(), ours.join().unwrap(), all)
    });
    std::fs::remove_dir_all(&dir).unwrap();

    let mut used = vec![0; RULES.len()];
    let mut names = HashSet::new();
    let mut wrong = vec![];
    let theirs = objdump.into_iter().zip(llvm_ours).zip(llvm_all);
    for (i, (&raw, ((objdump, llvm), llvm_all))) in words.iter().zip(theirs).enumerate() {
        let ours = disassemble(raw, BASE + i as u64 * 4, |_| None).to_string();
        let case = Case {
            raw,
            ours: Some(ours).filter(|text| *text != format!(".word {raw:#010x}")),
            objdump: Some(objdump).filter(|text| !text.starts_with(".inst ")),
            llvm,
            llvm_all: llvm_all.is_some(),
        };
        if let Some(text) = &case.ours {
            names.insert(text.split(' ').next().unwrap().to_owned());
        }
        if case.ours == case.objdump && case.ours.is_some() == case.llvm.is_some() {
            continue;
        }
        match RULES.iter().position(|rule| (rule.allows)(&case)) {
            Some(rule) => used[rule] += 1,
            None => wrong.push(format!(
                "{raw:#010x}: {:?}, objdump {:?}, llvm-mc {:?}",
                case.ours, case.objdump, case.llvm
            )),
        }
    }
    let shown = wrong[..wrong.len().min(40)].join("\n");
    assert!(wrong.is_empty(), "{} differ:\n{shown}", wrong.len());
    for (rule, used) in RULES.iter().zip(used) {
        println!("{used:6} {}", rule.reason);
        assert!(used > 0, "no word needs this rule: {}", rule.reason);
    }
    for name in ALIASES.split_whitespace() {
        assert!(names.contains(name), "no word gave `{name}`");
    }
}
