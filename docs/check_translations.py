#!/usr/bin/env python3
"""Keeps the translations of the README in step with the English one.

    python3 docs/check_translations.py            check
    python3 docs/check_translations.py --write    record that all of them agree

`README.i18n.yaml` holds a hash of every section in every language. Whoever
changes a section in one language brings the others along and records them
again, and so confirms that they say the same. Whether they do is for people to
judge; this only notices that somebody has to.
"""

import hashlib
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FILES = {"en": "README.md", "ja": "README.ja.md", "zh-CN": "README.zh-CN.md"}
RECORD = "README.i18n.yaml"
NOTE = """\
# A hash of every section of the README in each language, without its code. After
# a change, bring the other languages along, and then record all of them with
#   python3 docs/check_translations.py --write
"""


class Section:
    def __init__(self, heading, level):
        self.heading, self.level = heading, level
        self.text, self.code = [], []

    def hash(self):
        text = "\n".join([self.heading, *self.text]).strip()
        return hashlib.sha256(text.encode()).hexdigest()[:16]


def sections(markdown):
    found, code = [Section("", 0)], None
    for line in markdown.splitlines():
        if code is not None:
            code.append(line)
            if line == "```":
                code = None
        elif line.startswith("```"):
            code = [line]
            found[-1].code.append(code)
        elif heading := re.fullmatch(r"(#+) (.+)", line):
            found.append(Section(heading[2], len(heading[1])))
        else:
            found[-1].text.append(line.rstrip())
    return found


def slug(heading):
    """The anchor that GitHub gives a heading."""
    return re.sub(r"[^\w\- ]", "", heading.lower()).replace(" ", "-")


def links(section, all_sections):
    """Where the links of a section lead, in any order: languages differ in it."""
    anchors = [slug(other.heading) for other in all_sections]
    targets = []
    for target in re.findall(r"\]\(([^)\s]+)\)", "\n".join(section.text)):
        if target.removeprefix("/") in FILES.values():
            continue
        if target.startswith("#"):
            known = target[1:] in anchors
            target = f"section {anchors.index(target[1:])}" if known else f"nowhere: {target}"
        targets.append(target)
    return sorted(targets)


def broken(target):
    """What is wrong with a link to a file, if anything.

    A README is also shown where its directory is another one: crates.io resolves
    links against the directory of a package. A path from the root of the
    repository, with `/` in front, leads to the same file there and on GitHub.
    """
    if target.startswith("section ") or re.match(r"[a-z]+:", target):
        return None
    if not target.startswith("/"):
        return f"{target} is not a path from the root of the repository: /..."
    if not (ROOT / target[1:].partition("#")[0]).exists():
        return f"{target} does not exist"
    return None


def differences(texts):
    """What the languages have in common no longer, in words."""
    parsed = {language: sections(text) for language, text in texts.items()}
    english = parsed["en"]
    problems = []
    for language, own in parsed.items():
        name = FILES[language]
        for other in FILES.values():
            if other != name and f"](/{other})" not in texts[language]:
                problems.append(f"{name} has no link to {other}")
        if [s.level for s in own] != [s.level for s in english]:
            problems.append(f"{name} has other sections than {FILES['en']}")
            continue
        for section, model in zip(own, english):
            where = f"{name}, “{section.heading}”"
            if section.code != model.code:
                problems.append(f"{where}: the code differs from the English one")
            to = links(section, own)
            if to != links(model, english) or any(t.startswith("nowhere") for t in to):
                problems.append(f"{where}: the links differ from the English ones: {to}")
            problems += [f"{where}: {problem}" for target in to if (problem := broken(target))]
    return problems


def record(texts):
    parsed = {language: sections(text) for language, text in texts.items()}
    lines = [NOTE.rstrip()]
    for index, section in enumerate(parsed["en"]):
        if not section.heading:
            continue
        lines.append(f"{slug(section.heading)}:")
        lines += [f"  {language}: {own[index].hash()}" for language, own in parsed.items()]
    return "\n".join(lines) + "\n"


def changed(old, new):
    """The sections of the record that are not as they were."""

    def entries(text):
        found, key = {}, None
        for line in text.splitlines():
            if line.startswith("  ") and key:
                language, _, value = line.strip().partition(": ")
                found[key, language] = value
            elif line.endswith(":") and not line.startswith("#"):
                key = line[:-1]
        return found

    old, new = entries(old), entries(new)
    keys = sorted(key for key in old.keys() | new.keys() if old.get(key) != new.get(key))
    return [f"{FILES.get(language, language)}, #{section}" for section, language in keys]


def main(arguments):
    if arguments not in ([], ["--write"]):
        print(__doc__, file=sys.stderr)
        return 2
    texts = {language: (ROOT / name).read_text("utf-8") for language, name in FILES.items()}
    if problems := differences(texts):
        print("\n".join(problems), file=sys.stderr)
        return 1
    path, new = ROOT / RECORD, record(texts)
    if arguments:
        path.write_text(new, "utf-8")
        return 0
    old = path.read_text("utf-8") if path.exists() else ""
    if old == new:
        return 0
    print("These sections changed since the languages were last compared:", file=sys.stderr)
    print("\n".join(f"  {line}" for line in changed(old, new)), file=sys.stderr)
    print("Bring the others along, then record them: see README.i18n.yaml.", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
