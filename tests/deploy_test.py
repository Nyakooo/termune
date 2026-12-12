import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "deploy.sh"


@unittest.skipUnless(os.name == "posix", "requires a POSIX shell")
class Deployment(unittest.TestCase):
    def deploy(self, current="old healthy", fail=False):
        with tempfile.TemporaryDirectory() as tmp:
            docker = Path(tmp) / "docker"
            docker.write_text("""#!/bin/sh
echo "$*" >> "$LOG"
case "$*" in
    *" ps "*) if [ -n "$CURRENT" ]; then echo container; fi ;;
    *" config --images"*) echo proxy:latest ;;
    "image inspect "*) echo new ;;
    "inspect "*) echo "$CURRENT" ;;
    *" up "*) exit "$FAIL" ;;
esac
""")
            docker.chmod(0o755)
            log = Path(tmp) / "commands"
            result = subprocess.run(["sh", SCRIPT], env=dict(
                os.environ, PATH=tmp + ":/usr/bin:/bin", LOG=str(log), CURRENT=current, FAIL=str(int(fail))
            ), capture_output=True, text=True)
            self.assertEqual(result.returncode, int(fail), result.stderr)
            return log.read_text()

    def test_update(self):
        log = self.deploy()
        self.assertLess(log.index("tag old termune-lx-proxy:rollback"), log.index(" up "))
        self.assertLess(log.index("--wait "), log.index("image prune"))

    def test_failure(self):
        log = self.deploy(fail=True)
        self.assertIn(" logs ", log)
        self.assertNotIn("prune", log)
        self.assertNotIn("image rm", log)

    def test_retry(self):
        for current in ("", "new healthy", "bad unhealthy", "bad starting"):
            self.assertNotIn("tag ", self.deploy(current))
