"""t3code-documents.mjs on small made-up bundles: each finishes, with the document or an error.

Every run gets a time limit and a small heap, so a scan that never ends fails the test instead of
stalling CI."""

import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "t3code-documents.mjs"
SECONDS = 10


def extract(bundle):
    """Runs the script on `bundle` and returns (exit code, output, {file name: document})."""
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "bundle.mjs"
        path.write_text(bundle)
        out = Path(tmp) / "out"
        try:
            run = subprocess.run(
                ["node", "--max-old-space-size=64", str(SCRIPT), str(path), str(out)],
                capture_output=True, text=True, timeout=SECONDS,
            )
        except subprocess.TimeoutExpired:
            raise AssertionError(f"still running after {SECONDS} s") from None
        documents = {f.name: f.read_text() for f in out.glob("*.graphql")} if out.exists() else {}
        return run.returncode, run.stdout + run.stderr, documents


# A minified bundle names its query function with one letter and quotes with backticks.
CORE = "q(`PullRequestCore`,{document:`query PullRequestCore{a}`});"


class Finishes(unittest.TestCase):
    def assertFails(self, bundle, message):
        code, output, _ = extract(bundle)
        self.assertNotEqual(code, 0, output)
        self.assertIn(message, output)

    def test_minified_document_cut_off_after_a_backslash(self):
        self.assertFails(CORE + "q(`Other`,{document:`query Other{a(b:\\`", "unterminated string")

    def test_minified_document_cut_off(self):
        self.assertFails(CORE + "q(`Other`,{document:`query Other{a}", "unterminated string")

    def test_readable_document_cut_off_after_an_escaped_quote(self):
        self.assertFails('query$1("Named", {\n  document: "query Named{a(b:\\"', "unterminated string")


class Escapes(unittest.TestCase):
    def assertExtracts(self, bundle, name, document):
        code, output, documents = extract(bundle)
        self.assertEqual(code, 0, output)
        self.assertEqual(documents.get(name), document + "\n")

    def test_minified_document_with_an_escaped_backtick(self):
        self.assertExtracts(
            CORE + "q(`Other`,{document:`query Other{a(b:\"\\`\")}`});",
            "query-Other.graphql", 'query Other{a(b:"`")}',
        )

    def test_minified_document_with_escapes(self):
        self.assertExtracts(
            CORE + "q(`Other`,{document:`query Other{a(b:\"c\\\\d\\u0065\\n\")}`});",
            "query-Other.graphql", 'query Other{a(b:"c\\de\n")}',
        )

    def test_readable_document_with_escaped_quotes(self):
        self.assertExtracts(
            'query$1("Named", {\n  document: "query Named{a(b:\\"c\\")}"\n});',
            "query-Named.graphql", 'query Named{a(b:"c")}',
        )

    def test_template_holding_a_lone_double_quote(self):
        self.assertExtracts(
            CORE + "q(`Other`,{document:{variables:[],selections:[{name:'a',body:['\"']}],fragments:[]}});",
            "query-Other.graphql", 'query Other{a"}',
        )

    def test_template_holding_a_lone_backtick(self):
        self.assertExtracts(
            CORE + "q(`Other`,{document:{variables:[],selections:[{name:'a',body:['`']}],fragments:[]}});",
            "query-Other.graphql", "query Other{a`}",
        )

    def test_template_strings_in_every_quote(self):
        self.assertExtracts(
            CORE
            + "q(`Other`,{document:{variables:[],selections:[{name:'a',body:[`(b:\"\\``,\"c\\\"\",')']}],"
            + "fragments:[]}});",
            "query-Other.graphql", 'query Other{a(b:"`c")}',
        )


if __name__ == "__main__":
    unittest.main()
