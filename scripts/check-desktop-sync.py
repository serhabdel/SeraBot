#!/usr/bin/env python3
"""Keep the logic copied into crates/serabot-desktop-rune equal to the original.

Every UI-free module exists in both desktops. This script fails when one side
changed and the other did not, unless the difference is a declared one below.

    python scripts/check-desktop-sync.py          check
    python scripts/check-desktop-sync.py --copy   copy changed files over to Rune
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAIN = ROOT / "crates/serabot-desktop/src"
RUNE = ROOT / "crates/serabot-desktop-rune/src"

# Text that is meant to differ: (file, in the original, in the Rune copy).
IDENTITY = [
    ("creds.rs", 'CREDENTIAL_SERVICE: &str = "SeraBot"', 'CREDENTIAL_SERVICE: &str = "SeraBotRune"'),
    ("creds.rs", 'assert_eq!(CREDENTIAL_SERVICE, "SeraBot")', 'assert_eq!(CREDENTIAL_SERVICE, "SeraBotRune")'),
    ("creds.rs", 'PathBuf::from(base).join("SeraBot"))', 'PathBuf::from(base).join("SeraBotRune"))'),
    ("creds.rs", '.join(".config").join("SeraBot"))', '.join(".config").join("SeraBotRune"))'),
    ("updater.rs", "serabot-desktop-", "serabot-desktop-rune-"),
    ("updater.rs", '.join("SeraBot").join("updates")', '.join("SeraBotRune").join("updates")'),
    ("updater.rs", 'format!("serabot-desktop/{}"', 'format!("serabot-desktop-rune/{}"'),
    ("pc_stats.rs", "serabot-desktop-9.9.9", "serabot-desktop-rune-9.9.9"),
]
# Files that only the Dioxus app has.
DIOXUS_ONLY = re.compile(r"^(ui/.*|ui\.rs|ui_(?!highlight|tick).*\.rs|main\.rs|audio_capture\.rs)$")
# Files that only the Rune app has.
RUNE_ONLY = re.compile(r"^(app/.*|main\.rs)$")
# `lib.rs` differs by the modules above; compared without them.
LIB_ONLY = re.compile(r"(?:(?:///|#\[)[^\n]*\n)*pub mod audio_capture;\n")
# Tests in the original that read Dioxus markup or CSS.
MARKUP = ('.css"', 'ui.rs"', 'ui_connectors.rs"', "css_asset")
# The Rune copy's one addition: a session with no I/O, for scenes and view tests.
BEFORE_OFFLINE = "    /// The initial session value, with no I/O"
OFFLINE = """    /// A session with no worker, no saved sign-in and no network: scenes and
    /// view tests fill its public state with synthetic data.
    pub fn offline() -> Self {
        Self::assemble(String::new(), Theme::Dark, Vec::new(), String::new(), None)
    }

"""


def without_markup_tests(source: str) -> str:
    """Drops `#[test]` functions that read files the Rune copy does not have."""
    lines, out, i = source.split("\n"), [], 0
    while i < len(lines):
        if lines[i].strip() != "#[test]":
            out.append(lines[i])
            i += 1
            continue
        start = end = i
        while not re.match(r"\s*(pub )?fn ", lines[end]):
            end += 1
        indent = re.match(r"\s*", lines[end]).group()
        while lines[end] != indent + "}":
            end += 1
        block = lines[start : end + 1]
        i = end + 1
        if any(mark in line for mark in MARKUP for line in block):
            while out and out[-1].strip().startswith("///"):
                out.pop()
            # Drop the separator blank line too, also when the dropped test
            # was the last item before a closing brace: leaving it behind
            # would make the Rune copy fail `cargo fmt -- --check` (rustfmt
            # never keeps a blank line before a closing brace).
            if (
                out
                and out[-1] == ""
                and i < len(lines)
                and (lines[i] == "" or lines[i].lstrip().startswith("}"))
            ):
                out.pop()
        else:
            out += block
    return "\n".join(out)


def expected(name: str, source: str) -> str:
    for file, before, after in IDENTITY:
        if file == name:
            source = source.replace(before, after)
    if name == "lib.rs":
        source = LIB_ONLY.sub("", source)
    if name == "session.rs":
        source = source.replace(BEFORE_OFFLINE, OFFLINE + BEFORE_OFFLINE, 1)
    return without_markup_tests(source)


def files(base: Path, skip: re.Pattern) -> set[str]:
    names = {p.relative_to(base).as_posix() for p in base.rglob("*.rs")}
    return {n for n in names if not skip.match(n)}


def main() -> int:
    copy = "--copy" in sys.argv[1:]
    originals, copies = files(MAIN, DIOXUS_ONLY), files(RUNE, RUNE_ONLY)
    problems = [f"only in the Rune copy: {n}" for n in sorted(copies - originals)]
    for name in sorted(originals):
        want = expected(name, (MAIN / name).read_text(encoding="utf-8"))
        target = RUNE / name
        have = target.read_text(encoding="utf-8") if target.exists() else None
        if have is not None and want.strip() == have.strip():
            continue
        if copy:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(want, encoding="utf-8", newline="\n")
            print(f"copied {name}")
        else:
            problems.append(f"{'differs' if have is not None else 'missing in the Rune copy'}: {name}")
    if problems:
        print("The two desktops share this logic, but it is not the same in both:", file=sys.stderr)
        for line in problems:
            print(f"  {line}", file=sys.stderr)
        print("Make the change in both, or run: python scripts/check-desktop-sync.py --copy", file=sys.stderr)
        return 1
    print(f"{len(originals)} shared files match.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
