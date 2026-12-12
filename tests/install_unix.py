"""Exercise installer downloads with fixture binaries, never real installations."""
import hashlib
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

SCRIPT = Path(__file__).resolve().parents[1] / "install.sh"
BINARIES = {
    "x86_64-unknown-linux-gnu": struct.pack("<7s9xHH44x", b"\x7fELF\x02\x01\x01", 3, 62),
    "aarch64-unknown-linux-gnu": struct.pack("<7s9xHH44x", b"\x7fELF\x02\x01\x01", 2, 183),
    "x86_64-apple-darwin": struct.pack("<4I48x", 0xfeedfacf, 0x01000007, 3, 2),
    "aarch64-apple-darwin": struct.pack("<4I48x", 0xfeedfacf, 0x0100000c, 0, 2),
}

with tempfile.TemporaryDirectory() as root:
    root = Path(root)
    fixtures = root / "fixtures"
    mocks = root / "mocks"
    fixtures.mkdir()
    mocks.mkdir()
    checksums = []
    for target, content in BINARIES.items():
        binary = fixtures / f"termune-{target}"
        binary.write_bytes(content)
        checksums.append(f"{hashlib.sha256(content).hexdigest()}  {binary.name}\n")
    checksum_text = "".join(checksums)
    (fixtures / "SHA256SUMS").write_text(checksum_text)
    (mocks / "curl").write_text(f"#!{sys.executable}\n" + '''import os,sys,shutil
from pathlib import Path
args=sys.argv[1:]
if '-w' in args:
 if os.environ.get('MOCK_NO_RELEASE')=='1': sys.exit(22)
 print('https://github.com/Nyakooo/termune/releases/tag/v0.1.0',end='')
else:
 url=next(a for a in args if a.startswith('https://'))
 name=url.rsplit('/',1)[1]
 if not url.startswith('https://github.com/Nyakooo/termune/releases/download/v0.1.0/'): sys.exit(22)
 source=Path(os.environ['MOCK_FIXTURES'])/name
 if not source.is_file(): sys.exit(22)
 shutil.copyfile(source,args[args.index('-o')+1])
''')
    (mocks / "uname").write_text('#!/bin/sh\nif [ "$1" = -s ]; then printf "%s\\n" "$MOCK_OS"; else printf "%s\\n" "$MOCK_ARCH"; fi\n')
    (mocks / "sysctl").write_text('#!/bin/sh\nprintf "%s\\n" "${MOCK_APPLE_ARM:-0}"\n')
    for file in mocks.iterdir():
        file.chmod(0o755)
    destination = root / "install directory with spaces"
    env = dict(os.environ, PATH=f"{mocks}:{os.environ['PATH']}",
               TERMUNE_INSTALL_DIR=str(destination), TERMUNE_NO_MODIFY_PATH="1",
               MOCK_FIXTURES=str(fixtures), MOCK_OS="Linux", MOCK_ARCH="x86_64")
    env.pop("TERMUNE_VERSION", None)

    def run(success=True):
        result = subprocess.run(["sh", str(SCRIPT)], env=env, capture_output=True, text=True)
        assert (result.returncode == 0) == success, result.stdout + result.stderr
        assert not list(destination.glob(".termune.*"))
        return result

    for target, (system, architecture) in zip(BINARIES, [("Linux", "x86_64"), ("Linux", "aarch64"), ("Darwin", "x86_64"), ("Darwin", "arm64")]):
        env.update(MOCK_OS=system, MOCK_ARCH=architecture)
        run()
        installed = destination / "termune"
        assert installed.read_bytes() == BINARIES[target] and os.access(installed, os.X_OK)
    # Rosetta must choose a native Apple Silicon package.
    env.update(MOCK_OS="Darwin", MOCK_ARCH="x86_64", MOCK_APPLE_ARM="1")
    assert "aarch64-apple-darwin" in run().stdout
    env.update(MOCK_OS="Linux", MOCK_ARCH="x86_64", MOCK_APPLE_ARM="0", TERMUNE_VERSION="0.1.0")
    (fixtures / "SHA256SUMS").write_bytes(checksum_text.replace("\n", "\r\n").encode())
    run()
    asset = fixtures / "termune-x86_64-unknown-linux-gnu"
    original = asset.read_bytes()
    for invalid in (b"invalid" * 10, BINARIES["aarch64-unknown-linux-gnu"], BINARIES["x86_64-apple-darwin"], original[:20]):
        asset.write_bytes(invalid)
        (fixtures / "SHA256SUMS").write_text(f"{hashlib.sha256(invalid).hexdigest()}  {asset.name}\n")
        run(False)
        assert installed.read_bytes() == original
    asset.write_bytes(original)
    (fixtures / "SHA256SUMS").write_text(checksum_text)
    with tempfile.TemporaryDirectory() as home:
        env.update(HOME=home, SHELL="/bin/bash", TERMUNE_INSTALL_DIR="", TERMUNE_NO_MODIFY_PATH="0")
        profile = Path(home) / ".bashrc"
        profile.mkdir()
        result = run()
        assert "Add this directory to PATH" in result.stderr
        assert (Path(home) / ".local/bin/termune").read_bytes() == original
        profile.rmdir()
        run()
        run()
        assert profile.read_text().count("# Termune user executables") == 1
    env.update(TERMUNE_INSTALL_DIR=str(destination), TERMUNE_NO_MODIFY_PATH="1")
    # Bad downloads must leave the old executable intact.
    installed.write_bytes(b"previous working executable")
    (fixtures / "SHA256SUMS").write_text(checksum_text.replace(checksums[0][:64], "0" * 64))
    assert "SHA256 mismatch" in run(False).stderr
    assert installed.read_bytes() == b"previous working executable"
    (fixtures / "SHA256SUMS").write_text("")
    run(False)
    assert installed.read_bytes() == b"previous working executable"
    (fixtures / "SHA256SUMS").write_text(checksum_text)
    env["TERMUNE_VERSION"] = "../../bad"
    run(False)
    env.pop("TERMUNE_VERSION")
    env["MOCK_NO_RELEASE"] = "1"
    run(False)
    env.pop("MOCK_NO_RELEASE")
    env["MOCK_ARCH"] = "armv7l"
    run(False)
    print("PASS: four Unix targets, Rosetta, latest/pinned versions, paths with spaces, PATH recovery, CRLF, binary headers, checksum failures, no release, unsupported architecture and safe updates")
