#!/usr/bin/env python3
"""Extract only the release-note body matching a Git tag."""
import argparse
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parent.parent
TAG_PATTERN = re.compile(r"v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?")
HEADING_PATTERN = re.compile(rf"(?:## |# Termune )({TAG_PATTERN.pattern})")
FENCE_PATTERN = re.compile(r" {0,3}(`{3,}|~{3,})(.*)")


def extract_release_notes(tag: str, source: Path) -> str:
    if not TAG_PATTERN.fullmatch(tag):
        raise ValueError(f"Invalid release tag: {tag}")

    lines = source.read_text(encoding="utf-8").splitlines()
    headings = {}
    closing_fence = None
    for index, line in enumerate(lines):
        if closing_fence:
            if closing_fence.fullmatch(line):
                closing_fence = None
            continue
        if fence := FENCE_PATTERN.fullmatch(line):
            marker, info = fence.groups()
            if marker[0] == "~" or "`" not in info:
                closing_fence = re.compile(rf" {{0,3}}{marker}{marker[0]}*[ \t]*")
        elif heading := HEADING_PATTERN.fullmatch(line.strip()):
            headings[index] = heading.group(1)

    matches = [index for index, version in headings.items() if version == tag]
    if len(matches) != 1:
        raise ValueError(
            f"Expected exactly one release heading for {tag} in {source}, found {len(matches)}"
        )

    start = matches[0]
    end = next((index for index in headings if index > start), len(lines))

    # GitHub already renders the release title above the description.
    # Remove the matching changelog heading to avoid displaying it twice.
    section_body = lines[start + 1:end]
    while section_body and (
        not section_body[-1].strip() or section_body[-1].strip() == "---"
    ):
        section_body.pop()

    if not any(line.strip() for line in section_body):
        raise ValueError(f"Release notes section for {tag} is empty")

    return "\n".join(section_body).strip() + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True, help="Release tag, for example v0.1.9")
    parser.add_argument(
        "--source", type=Path, default=ROOT / "RELEASE_NOTES.md",
        help="Markdown changelog to extract from",
    )
    parser.add_argument("--output", type=Path, help="Output file; stdout when omitted")
    args = parser.parse_args()

    try:
        result = extract_release_notes(args.tag, args.source)
    except (OSError, ValueError) as error:
        parser.error(str(error))

    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(result, encoding="utf-8")
    else:
        print(result, end="")


if __name__ == "__main__":
    main()
