#!/usr/bin/env -S uv run --script
# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0
# /// script
# requires-python = ">=3.10"
# dependencies = ["fonttools"]
# ///
# cspell:ignore Hang Hani Hira Jpan Kana Kore Zinh zmth zsye Zyyy

"""Generate internal/common/font_coverage/writing_systems.rs, the codepoint sets that
`i_slint_common::font_coverage` tests fonts against.

The header of the generated file explains where the sets come from.

Usage: scripts/generate_font_coverage.py <fontconfig source checkout>
"""

import json
import re
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

# `uv run --script` installs fontTools from the dependencies above. The environment that
# CI type-checks scripts in doesn't have it.
from fontTools import unicodedata  # ty: ignore[unresolved-import]

REPO = Path(__file__).resolve().parent.parent
OUTPUT = REPO / "internal/common/font_coverage/writing_systems.rs"

# How many codepoints each CJK sample keeps.
CJK_SAMPLE_SIZE = 100
CJK_LANGUAGES = {"ja": "Jpan", "ko": "Kore", "zh_cn": "Hans", "zh_tw": "Hant"}
CJK_NAMES = {
    "Jpan": "Japanese",
    "Kore": "Korean",
    "Hans": "Simplified Chinese",
    "Hant": "Traditional Chinese",
}
# The longest line of the generated file.
LINE_WIDTH = 100
CJK_SCRIPTS = {"Hani", "Hira", "Kana", "Hang"}


def read_orth(fc_lang: Path, name: str, used_files: set) -> list[str]:
    """Returns the lines of an orth file with its includes expanded, like fc-lang.py."""
    used_files.add(name)
    lines = []
    for line in (fc_lang / name).read_text(encoding="utf-8").splitlines():
        if line.startswith("include "):
            lines += read_orth(fc_lang, line[8:].strip(), used_files)
        else:
            line = line.split("#")[0].strip().split("\t")[0].strip()
            if line:
                lines.append(line)
    return lines


def parse_orth(lines: list[str]) -> set[int]:
    """Parses orth lines into a codepoint set, like `parse_orth_file` in fc-lang.py."""
    charset = set()
    for line in lines:
        delete = line.startswith("-")
        if delete:
            line = line[1:]
        if "-" in line:
            parts = line.split("-")
        elif ".." in line:
            parts = line.split("..")
        else:
            parts = [line]
        start = int(parts[0], 16)
        end = int(parts[1], 16) if len(parts) > 1 else start
        codepoints = set(range(start, end + 1))
        if delete:
            charset -= codepoints
        else:
            charset |= codepoints
    return charset


def main_script(codepoints: set[int]) -> str:
    counts = Counter(unicodedata.script(chr(c)) for c in codepoints)
    for common in ("Zyyy", "Zinh", "Zzzz"):
        counts.pop(common, None)
    return counts.most_common(1)[0][0]


def fontique_samples() -> tuple[Path, dict[str, set[int]]]:
    """Returns the path of fontique's script.rs and the sample codepoints per script it lists."""
    metadata = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--format-version",
                "1",
                "--manifest-path",
                str(REPO / "Cargo.toml"),
            ]
        )
    )
    manifest = next(
        p["manifest_path"] for p in metadata["packages"] if p["name"] == "fontique"
    )
    script_rs = Path(manifest).parent / "src/script.rs"
    source = script_rs.read_text(encoding="utf-8")
    samples = {}
    for tag, literal in re.findall(
        r'Script::from_bytes\(\*b"(\w{4})"\),\s*"((?:[^"\\]|\\.)*)"', source
    ):
        text = re.sub(
            r"\\u\{([0-9a-fA-F]+)\}", lambda m: chr(int(m.group(1), 16)), literal
        )
        assert "\\" not in text, f"unhandled escape in the {tag} sample"
        samples[tag] = {ord(c) for c in text}
    return script_rs, samples


# REUSE-IgnoreStart
def orth_copyrights(text: str) -> set[str]:
    """Returns the copyright notices of an orth file, such as `2002 Keith Packard`."""
    notices = set()
    lines = text.splitlines()
    for i, line in enumerate(lines):
        match = re.match(r"# Copyright (?:©|\(C\))(.*)$", line)
        if not match:
            continue
        notice = match.group(1).strip()
        if not re.fullmatch(r"\d{4}", notice):
            notices.add(notice)
            continue
        # A notice with only a year lists its holders on the comment lines that follow.
        for holder in lines[i + 1 :]:
            if not holder.startswith("# ") or not holder[2:].strip():
                break
            notices.add(f"{notice} {holder[2:].strip()}")
    return notices


# REUSE-IgnoreEnd


def even_sample(codepoints: set[int], size: int) -> set[int]:
    ordered = sorted(codepoints)
    return {ordered[i * len(ordered) // size] for i in range(min(size, len(ordered)))}


def set_tokens(codepoints: set[int]) -> list[str]:
    """Returns the codepoints in hex, with runs as ranges, such as `0041-005A`."""
    ranges = []
    for c in sorted(codepoints):
        if ranges and ranges[-1][1] + 1 == c:
            ranges[-1][1] = c
        else:
            ranges.append([c, c])
    return [f"{a:04X}" if a == b else f"{a:04X}-{b:04X}" for a, b in ranges]


def string_literal(tokens: list[str], indent: str) -> list[str]:
    """Returns a string literal of the space-separated tokens, wrapped with `\\` continuations."""
    lines = [indent + '"']
    for token in tokens:
        # The separating space, the token, and a possible ` \\` continuation.
        if len(lines[-1]) + 1 + len(token) + 2 > LINE_WIDTH:
            lines[-1] += " \\"
            lines.append(indent + " ")
        elif not lines[-1].endswith(('"', " ")):
            lines[-1] += " "
        lines[-1] += token
    lines[-1] += '",'
    return lines


def entry(tag: str, sets: list[set[int]], source: str) -> list[str]:
    name = CJK_NAMES.get(tag) or unicodedata.script_name(tag).replace("_", " ")
    lines = [f"    // {name}: {source}"]
    single = string_literal(set_tokens(sets[0]), "")
    if len(sets) == 1 and len(single) == 1:
        line = f'    (*b"{tag}", &[{single[0][:-1]}]),'
        if len(line) <= LINE_WIDTH:
            return lines + [line]
    lines.append(f'    (*b"{tag}", &[')
    for codepoints in sets:
        lines += string_literal(set_tokens(codepoints), " " * 8)
    lines.append("    ]),")
    return lines


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    fontconfig = Path(sys.argv[1])
    fc_lang = fontconfig / "fc-lang"
    meson = (fc_lang / "meson.build").read_text(encoding="utf-8")
    # `und_zmth` and `und_zsye` are math and emoji symbols, not languages.
    orth_names = [
        n for n in re.findall(r"'([\w-]+\.orth)'", meson) if not n.startswith("und_")
    ]

    languages = {}
    used_by = {}
    for name in orth_names:
        used = set()
        languages[name[: -len(".orth")]] = parse_orth(read_orth(fc_lang, name, used))
        used_by[name[: -len(".orth")]] = used

    by_script = defaultdict(list)
    for lang, codepoints in languages.items():
        script = main_script(codepoints)
        if script not in CJK_SCRIPTS:
            by_script[script].append(lang)

    records = {}
    # What the sets of each writing system come from, for its comment.
    sources = {}
    used_files = set()
    for script, langs in by_script.items():
        minimal = []
        for lang in sorted(langs):
            charset = languages[lang]
            if any(languages[other] < charset for other in langs):
                continue
            if any(languages[kept] == charset for kept in minimal):
                continue
            minimal.append(lang)
            used_files |= used_by[lang]
        records[script] = [languages[lang] for lang in minimal]
        sources[script] = ", ".join(minimal)

    for lang, tag in CJK_LANGUAGES.items():
        others = set().union(
            *(languages[other] for other in CJK_LANGUAGES if other != lang)
        )
        records[tag] = [even_sample(languages[lang] - others, CJK_SAMPLE_SIZE)]
        sources[tag] = lang
        used_files |= used_by[lang]

    script_rs, samples = fontique_samples()
    sampled_scripts = []
    for script, codepoints in samples.items():
        if script not in records and script not in CJK_SCRIPTS:
            records[script] = [codepoints]
            sources[script] = "fontique"
            sampled_scripts.append(script)

    # REUSE-IgnoreStart
    commit = subprocess.check_output(
        ["git", "-C", str(fontconfig), "rev-parse", "HEAD"], text=True
    ).strip()
    copyrights = set()
    licenses = set()
    for name in used_files:
        header = (fc_lang / name).read_text(encoding="utf-8")
        copyrights |= orth_copyrights(header)
        licenses.add(
            "HPND" if "SPDX-License-Identifier: HPND" in header else "HPND-sell-variant"
        )
    parley_copyright = re.search(
        r"^// Copyright (.*)$", script_rs.read_text(encoding="utf-8"), re.MULTILINE
    )
    assert parley_copyright, f"no copyright line in {script_rs}"
    lines = ["// cSpell: disable"]
    lines += [f"// SPDX-FileCopyrightText: Copyright {c}" for c in sorted(copyrights)]
    lines.append(f"// SPDX-FileCopyrightText: Copyright {parley_copyright.group(1)}")
    expression = " AND ".join(sorted(licenses) + ["(Apache-2.0 OR MIT)"])
    lines.append(f"// SPDX-License-Identifier: {expression}")
    # REUSE-IgnoreEnd
    lines += [
        "",
        "// Generated by scripts/generate_font_coverage.py. Don't edit.",
        "//",
        "// A font supports a writing system when it maps every codepoint of one of its sets.",
        "// The sets come from:",
        f"// - The fc-lang orthographies of fontconfig {commit},",
        "//   which list the characters that each language needs.",
        "//   Each set is the orthography of a language written in the script.",
        "//   An orthography that contains all characters of another one of the same script",
        "//   is left out, since a font that maps it also maps the other one.",
        "// - For Japanese, Korean, and Simplified and Traditional Chinese, which share most",
        f"//   characters: {CJK_SAMPLE_SIZE} evenly spread codepoints of their orthography that the",
        "//   other three lack.",
        "// - For scripts that no orthography covers: up to 16 sample characters per script",
        f"//   from {script_rs.parent.parent.name}.",
        "// The comment of each writing system names the orthographies of its sets, in order,",
        "// or fontique.",
        "",
        "use super::WritingSystem;",
        "",
        "/// The codepoint sets of each writing system, sorted by writing system.",
        "/// Each set lists its codepoints and ranges in hex, such as `0041-005A`.",
        "#[rustfmt::skip]",
        "pub(super) const WRITING_SYSTEMS: &[(WritingSystem, &[&str])] = &[",
    ]
    for tag in sorted(records):
        assert len(records[tag]) < 256
        lines += entry(tag, records[tag], sources[tag])
    lines.append("];")
    OUTPUT.write_text("\n".join(lines) + "\n", encoding="utf-8")

    print(f"{len(records)} writing systems")
    print(
        f"from fontconfig orthographies: {', '.join(sorted(set(records) - set(sampled_scripts)))}"
    )
    print(f"from fontique samples: {len(sampled_scripts)} scripts")


if __name__ == "__main__":
    main()
