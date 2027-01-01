"""Writes encodings.txt: the A64 encodings that LeMU has, from Arm's own data.

Usage: python3 -I extract.py Instructions.json > encodings.txt

Instructions.json is a part of Arm's machine-readable architecture specification,
"Features, Registers, A64, A32/T32", under the BSD 3-Clause licence (see LICENSE).
It is too large to keep here. An encoding is taken unless its conditions need a
feature that is not in FEATURES. Of those that need one in VECTORS only the classes
in CLASSES are taken, and of these not the ones of Advanced SIMD that compute with
floating point, because LeMU does not have all of them yet. Their names begin as one of
FLOATING does.

Each line is NAME MASK BITS, then !MASK:BITS for every pattern that Arm's conditions
on fields take out of the encoding. Bits that only "should be" 0 or 1 are not part of
the mask: a processor may ignore them.
"""

import hashlib
import json
import sys

VECTORS = {"FEAT_FP", "FEAT_AdvSIMD"}
FEATURES = {"FEAT_CRC32", "FEAT_LSE"} | VECTORS
# The part of a name that tells the class, as in LDR_B_ldst_regoff.
CLASSES = {
    "ldst_unscaled",
    "ldst_immpost",
    "ldst_immpre",
    "ldst_regoff",
    "ldst_pos",
    "ldstpair_off",
    "ldstpair_post",
    "ldstpair_pre",
    "ldstnapair_offs",
    "loadlit",
    "asisdlse",
    "asisdlsep",
    "asisdlso",
    "asisdlsop",
    "floatdp1",
    "floatdp2",
    "floatdp3",
    "floatcmp",
    "floatccmp",
    "floatsel",
    "floatimm",
    "float2int",
    "float2fix",
    "asimdins",
    "asimdperm",
    "asimdtbl",
    "asimdext",
    "asimdimm",
    "asisdone",
    "asimdall",
    "asimdsame",
    "asisdsame",
    "asimdmisc",
    "asisdmisc",
    "asisdpair",
    "asimddiff",
    "asisddiff",
    "asimdshf",
    "asisdshf",
    "asimdelem",
    "asisdelem",
}

# How the names of instructions for floating point begin, in the classes of Advanced SIMD.
FLOATING = ("F", "SCVTF", "UCVTF")

EVERYTHING = (0, 0)


def pattern(value, low):
    """Mask and bits of a value such as '01x' whose last digit is bit `low`."""
    digits = value.strip("'")
    mask = int("".join("0" if d == "x" else "1" for d in digits), 2)
    bits = int("".join("1" if d == "1" else "0" for d in digits), 2)
    return mask << low, bits << low


def overlap(a, b):
    """The words that match both patterns, as a pattern; None if there are none."""
    if (a[1] ^ b[1]) & a[0] & b[0]:
        return None
    return a[0] | b[0], a[1] | b[1]


def overlaps(some, others):
    found = (overlap(a, b) for a in some for b in others)
    return [both for both in found if both]


def where(condition, wanted, fields, features):
    """Patterns that together match the words for which the condition is `wanted`."""
    kind = condition["_type"]
    if kind == "AST.Bool":
        return [EVERYTHING] if condition["value"] == wanted else []
    if kind == "AST.Function" and condition["name"] == "IsFeatureImplemented":
        (feature,) = condition["arguments"]
        return [EVERYTHING] if (feature["value"] in features) == wanted else []
    if kind == "AST.UnaryOp" and condition["op"] == "!":
        return where(condition["expr"], not wanted, fields, features)
    if kind == "AST.BinaryOp":
        op, left, right = condition["op"], condition["left"], condition["right"]
        if op in ("&&", "||"):
            sides = [where(side, wanted, fields, features) for side in (left, right)]
            return overlaps(*sides) if (op == "&&") == wanted else sides[0] + sides[1]
        if op in ("==", "!=", "IN"):
            values = right["values"] if op == "IN" else [right]
            matches = [pattern(v["value"], fields[left["value"]]) for v in values]
            if (op != "!=") == wanted:
                return matches
            # Words outside a pattern differ from it in at least one bit.
            outside = [EVERYTHING]
            for mask, bits in matches:
                single = [1 << i for i in range(32) if mask >> i & 1]
                outside = overlaps(outside, [(bit, ~bits & bit) for bit in single])
            return outside
    raise ValueError(f"unknown condition {condition}")


def encodings(node, features, conditions=(), fields={}):
    """Name, mask, bits and refused patterns of every encoding below a node."""
    if node["_type"] == "Instruction.InstructionAlias":
        return
    # Conditions may name fields of a group that contains the encoding.
    conditions = [*conditions, node["condition"]]
    parts = node["encoding"]["values"]
    fields = fields | {part.get("name"): part["range"]["start"] for part in parts}
    if node["_type"] != "Instruction.Instruction":
        for child in node["children"]:
            yield from encodings(child, features, conditions, fields)
        return
    mask = bits = 0
    for part in parts:
        low = part["range"]["start"]
        fixed, value = pattern(part["value"]["value"], low)
        fixed &= ~pattern(part["should_be_mask"]["value"], low)[1]
        mask |= fixed
        bits |= value & fixed
    refused = [p for c in conditions for p in where(c, False, fields, features)]
    if EVERYTHING not in refused:
        refused = sorted({p for p in refused if overlap(p, (mask, bits))})
        yield node["name"], mask, bits, refused


def is_wanted(name):
    """Whether an encoding that needs one of VECTORS is one of those that LeMU has."""
    groups = [group for group in CLASSES if f"_{group}_" in f"{name}_"]
    is_vector = any(group.startswith(("asimd", "asisd")) for group in groups)
    return bool(groups) and not (is_vector and name.startswith(FLOATING))


def main():
    with open(sys.argv[1], "rb") as file:
        data = file.read()
    specification = json.loads(data)
    (a64,) = [s for s in specification["instructions"] if s["name"] == "A64"]
    others = {name for name, *_ in encodings(a64, FEATURES - VECTORS)}
    rows = [row for row in encodings(a64, FEATURES) if row[0] in others or is_wanted(row[0])]
    print("# Made by extract.py from Arm's Instructions.json; see LICENSE.")
    print(f"# Release {specification['_meta']['version']['ref']}, SHA-256")
    print(f"# {hashlib.sha256(data).hexdigest()}")
    print(f"# {len(rows)} encodings: NAME MASK BITS, then !MASK:BITS for what is not part of one.")
    for name, mask, bits, refused in rows:
        print(name, f"{mask:08x}", f"{bits:08x}", *(f"!{m:08x}:{b:08x}" for m, b in refused))


main()
