"""Tests for versions.sh, run against stub gh, curl, docker and sleep commands."""

import os
import pathlib
import shutil
import subprocess
import tempfile
import textwrap
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE / "versions.sh"

GH_TOKEN = "gh-token-sentinel-4c1d"
REGISTRY_TOKEN = "registry-token-sentinel-9a7e"

# Each stub logs its arguments, then fails while its counter is below FAIL_<OP>. A failed
# attempt prints partial output first, as a dropped connection can.
STUB = textwrap.dedent(
    """\
    #!/usr/bin/env bash
    set -u
    stubs="$(dirname "$0")"
    printf '%s\\n' "$(basename "$0") $*" >> "$stubs/calls.log"
    op="$1"; shift
    count_file="$stubs/count.$op"
    count=$(( $(cat "$count_file" 2>/dev/null || echo 0) + 1 ))
    echo "$count" > "$count_file"
    fail_var="FAIL_$op"
    if [ "$count" -le "${!fail_var:-0}" ]; then
      echo "partial-$op"
      echo "$op: HTTP 503 Service Unavailable" >&2
      exit 1
    fi
    """
)

COMMANDS = {
    "gh": """\
        "$stubs/stub" GH "$@" || exit 1
        echo v2.99.1
        """,
    "curl": """\
        case "$*" in
          *v2/token*)
            "$stubs/stub" TOKEN "$@" || { echo 'curl: (22) The requested URL returned error: 503' >&2; exit 22; }
            printf '{"token":"%s"}\\n' "$REGISTRY_TOKEN_VALUE" ;;
          *tags/list*)
            "$stubs/stub" TAGS "$@" || { echo 'curl: (22) The requested URL returned error: 503' >&2; exit 22; }
            # The token must arrive on stdin as a header line, never as an argument.
            cat > "$stubs/tags.stdin"
            echo '{"tags":["14.0.3","15.0.1","15.0.0-rc1","15.0.1-rootless","9.0.0"]}' ;;
          *) echo "unexpected curl call: $*" >&2; exit 2 ;;
        esac
        """,
    "docker": """\
        case "$1" in
          pull) "$stubs/stub" PULL "$@" || { echo 'Error response from daemon: 503' >&2; exit 1; } ;;
          image) echo 'codeberg.org/forgejo/forgejo@sha256:abc123' ;;
          *) exit 2 ;;
        esac
        """,
    "sleep": """\
        printf '%s\\n' "$*" >> "$stubs/sleeps.log"
        """,
}


class VersionsTest(unittest.TestCase):
    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.stubs = self.tmp / "stubs"
        self.stubs.mkdir()
        self._write(self.stubs / "stub", STUB)
        for name, body in COMMANDS.items():
            self._write(
                self.stubs / name,
                '#!/usr/bin/env bash\nstubs="$(dirname "$0")"\n'
                + textwrap.dedent(body),
            )
        self.env_file = self.tmp / "github_env"
        self.summary = self.tmp / "summary"
        self.env_file.touch()
        self.summary.touch()

    def _write(self, path, text):
        path.write_text(text)
        path.chmod(0o755)

    def run_script(self, token=REGISTRY_TOKEN, **fail):
        env = {
            "PATH": f"{self.stubs}:{os.environ['PATH']}",
            "HOME": str(self.tmp),
            "GH_TOKEN": GH_TOKEN,
            "REGISTRY_TOKEN_VALUE": token,
            "GITHUB_ENV": str(self.env_file),
            "GITHUB_STEP_SUMMARY": str(self.summary),
        }
        env.update({f"FAIL_{op}": str(n) for op, n in fail.items()})
        return subprocess.run(
            ["bash", str(SCRIPT)], env=env, capture_output=True, text=True, timeout=60
        )

    def calls(self, op):
        path = self.stubs / f"count.{op}"
        return int(path.read_text()) if path.exists() else 0

    def sleeps(self):
        path = self.stubs / "sleeps.log"
        return path.read_text().split() if path.exists() else []

    def assert_found_versions(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.env_file.read_text(),
            "E2E_GH_VERSION=2.99.1\n"
            "E2E_FORGEJO_IMAGE=codeberg.org/forgejo/forgejo:15.0.1\n",
        )
        self.assertIn("- Forgejo 15.0.1", self.summary.read_text())

    def test_finds_latest_versions(self):
        result = self.run_script()
        self.assert_found_versions(result)
        self.assertEqual(self.sleeps(), [])

    def test_recovers_from_one_503_on_each_lookup(self):
        for op in ("GH", "TOKEN", "TAGS", "PULL"):
            with self.subTest(op=op):
                self.setUp()
                result = self.run_script(**{op: 1})
                self.assert_found_versions(result)
                self.assertEqual(self.calls(op), 2)
                self.assertEqual(self.sleeps(), ["30"])
                self.assertIn("retrying in 30s", result.stderr)

    def test_recovers_on_the_last_of_five_retries(self):
        result = self.run_script(TAGS=5)
        self.assert_found_versions(result)
        self.assertEqual(self.calls("TAGS"), 6)
        self.assertEqual(self.sleeps(), ["30"] * 5)

    def test_sustained_outage_stops_with_service_and_operation(self):
        cases = {
            "GH": "GitHub: find the latest gh release",
            "TOKEN": "Codeberg registry: get a pull token",
            "TAGS": "Codeberg registry: list Forgejo image tags",
            "PULL": "Codeberg registry: pull codeberg.org/forgejo/forgejo:15.0.1",
        }
        for op, diagnostic in cases.items():
            with self.subTest(op=op):
                self.setUp()
                result = self.run_script(**{op: 99})
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.calls(op), 6)
                self.assertEqual(self.sleeps(), ["30"] * 5)
                self.assertIn(
                    f"::error::{diagnostic} failed after 6 attempts", result.stderr
                )
                # Tests must not start on the pinned fallback.
                self.assertEqual(self.env_file.read_text(), "")

    def test_failed_attempt_output_never_reaches_the_versions(self):
        result = self.run_script(GH=1, TAGS=1)
        self.assert_found_versions(result)
        self.assertNotIn("partial", self.env_file.read_text())
        self.assertNotIn("partial", self.summary.read_text())

    def test_invalid_tokens_never_reach_logs_or_headers(self):
        for token in (r"first\nsecret-tail\n::notice::injected", r"secret-tail\r",
                      r"secret-tail\u0000", 'secret-tail"} {"token":"second', ""):
            with self.subTest(token=token):
                self.setUp()
                result = self.run_script(token=token)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.calls("TAGS"), 0)
                self.assertNotIn("secret-tail", result.stdout + result.stderr)
                self.assertNotIn("::add-mask::", result.stdout)
                self.assertEqual(self.env_file.read_text(), "")

    def test_tokens_stay_out_of_arguments_and_logs(self):
        for fail in ({}, {"TAGS": 99}, {"PULL": 99}):
            with self.subTest(fail=fail):
                self.setUp()
                result = self.run_script(**fail)
                log = (self.stubs / "calls.log").read_text()
                self.assertNotIn(REGISTRY_TOKEN, log)
                self.assertNotIn(GH_TOKEN, log)
                # Actions hides a value only after ::add-mask::, so that line is the one
                # place the registry token may appear.
                lines = (result.stdout + result.stderr).splitlines()
                self.assertIn(f"::add-mask::{REGISTRY_TOKEN}", lines)
                leaks = [
                    line
                    for line in lines
                    if REGISTRY_TOKEN in line and not line.startswith("::add-mask::")
                ]
                self.assertEqual(leaks, [])
                self.assertNotIn(GH_TOKEN, result.stdout + result.stderr)
                for path in (self.env_file, self.summary):
                    self.assertNotIn(REGISTRY_TOKEN, path.read_text())
                if not fail:
                    self.assertEqual(
                        (self.stubs / "tags.stdin").read_text(),
                        f"Authorization: Bearer {REGISTRY_TOKEN}\n",
                    )


if __name__ == "__main__":
    unittest.main()
