#!/usr/bin/env python3
import argparse
import pathlib
import re
import sys
import tempfile

EXPECTED = {
    "aarch64-apple-darwin": "SHA256_DARWIN_ARM64",
    "x86_64-apple-darwin": "SHA256_DARWIN_X64",
    "aarch64-unknown-linux-gnu": "SHA256_LINUX_ARM64",
    "x86_64-unknown-linux-gnu": "SHA256_LINUX_X64",
}

HEX64 = re.compile(r"^[0-9a-f]{64}$")


def parse_checksums(path: pathlib.Path, version: str) -> dict[str, str]:
    digests: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        parts = line.strip().split()
        if len(parts) < 2:
            continue
        digest, name = parts[0].lower(), parts[-1].lstrip("*")
        if not HEX64.match(digest):
            raise SystemExit(f"Invalid SHA-256 digest in {path}: {digest}")
        for target, key in EXPECTED.items():
            expected_name = f"v4agent-v{version}-{target}.tar.gz"
            if name == expected_name:
                digests[key] = digest
    missing = [t for t, k in EXPECTED.items() if k not in digests]
    if missing:
        raise SystemExit(f"Missing checksums for targets: {', '.join(missing)}")
    return digests


def render_formula(template_path: pathlib.Path, version: str, digests: dict[str, str]) -> str:
    txt = template_path.read_text(encoding="utf-8")
    txt = txt.replace("{{VERSION}}", version)
    for key, val in digests.items():
        txt = txt.replace("{{" + key + "}}", val)
    if "{{" in txt or "}}" in txt:
        raise SystemExit("Unreplaced template placeholder remaining in formula")
    return txt


def audit_formula(txt: str) -> None:
    for url in re.findall(r'url\s+"([^"]+)"', txt):
        if not url.startswith("https://github.com/samuraisatoshi/"):
            raise SystemExit(f"Untrusted URL: {url}")
    digests = re.findall(r'sha256\s+"([^"]+)"', txt)
    if len(digests) != 4:
        raise SystemExit(f"Expected 4 sha256 stanzas, got {len(digests)}")
    for d in digests:
        if not HEX64.match(d):
            raise SystemExit(f"Invalid sha256 digest: {d}")
    for bad in ('system "curl', "system 'curl", "`", "%x(", "eval("):
        if bad in txt:
            raise SystemExit(f"Forbidden dynamic execution construct: {bad}")


def self_test(template_path: pathlib.Path) -> None:
    version = "0.2.1"
    with tempfile.TemporaryDirectory() as tmp:
        sums = pathlib.Path(tmp) / "SHA256SUMS.txt"
        lines = []
        for idx, target in enumerate(EXPECTED, start=1):
            lines.append(f"{str(idx) * 64}  v4agent-v{version}-{target}.tar.gz")
        sums.write_text("\n".join(lines) + "\n", encoding="utf-8")
        rendered = render_formula(template_path, version, parse_checksums(sums, version))
        audit_formula(rendered)
        print(rendered)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--template",
        default=str(pathlib.Path(__file__).resolve().parent.parent / "packaging/homebrew/v4agent.rb.tmpl"),
    )
    parser.add_argument("--version")
    parser.add_argument("--checksums")
    parser.add_argument("--output")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    template_path = pathlib.Path(args.template)
    if args.self_test:
        self_test(template_path)
        return 0

    if not args.version or not args.checksums or not args.output:
        parser.error("--version, --checksums, and --output are required unless --self-test is set")

    ver = args.version.lstrip("v")
    digests = parse_checksums(pathlib.Path(args.checksums), ver)
    rendered = render_formula(template_path, ver, digests)
    audit_formula(rendered)
    out = pathlib.Path(args.output)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(rendered, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
