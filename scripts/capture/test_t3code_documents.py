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
        path.write_bytes(bundle.encode("utf-8"))
        out = Path(tmp) / "out"
        try:
            run = subprocess.run(
                ["node", "--max-old-space-size=64", str(SCRIPT), str(path), str(out)],
                capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=SECONDS,
            )
        except subprocess.TimeoutExpired:
            raise AssertionError(f"still running after {SECONDS} s") from None
        documents = {f.name: f.read_bytes().decode("utf-8") for f in out.glob("*.graphql")} if out.exists() else {}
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


class Utf8(unittest.TestCase):
    """A bundle is UTF-8; a document keeps every character it holds."""

    TEXT = "caf\u00e9 \u65e5\u672c\u8a9e \U0001f389"

    def assertKeeps(self, bundle, name, document):
        code, output, documents = extract(bundle)
        self.assertEqual(code, 0, output)
        self.assertEqual(documents.get(name), document + "\n")

    def test_readable_document(self):
        self.assertKeeps(
            f'query$1("Named", {{\n  document: "query Named{{a(b:\\"{self.TEXT}\\")}}"\n}});',
            "query-Named.graphql", f'query Named{{a(b:"{self.TEXT}")}}',
        )

    def test_minified_document(self):
        self.assertKeeps(
            CORE + f'q(`Other`,{{document:`query Other{{a(b:"{self.TEXT}")}}`}});',
            "query-Other.graphql", f'query Other{{a(b:"{self.TEXT}")}}',
        )

    def test_minified_template(self):
        self.assertKeeps(
            CORE + f"q(`Other`,{{document:{{variables:[],selections:[{{name:'a',body:['(b:\"{self.TEXT}\")']}}],"
            + "fragments:[]}});",
            "query-Other.graphql", f'query Other{{a(b:"{self.TEXT}")}}',
        )


# T3 Code's own merge mutation names the minified mutation function.
MERGE = "m(`MergePullRequest`,{document:`mutation MergePullRequest{a}`});"


class Kinds(unittest.TestCase):
    """Each operation is a query or a mutation only when its bundle says which."""

    def assertRefuses(self, bundle, message):
        code, output, documents = extract(bundle)
        self.assertNotEqual(code, 0, output)
        self.assertIn(message, output)
        self.assertEqual(documents, {})

    def test_minified_functions_name_the_kinds(self):
        code, output, documents = extract(CORE + MERGE + "q(`Other`,{document:`query Other{b}`});")
        self.assertEqual(code, 0, output)
        self.assertEqual(
            documents,
            {
                "query-PullRequestCore.graphql": "query PullRequestCore{a}\n",
                "mutation-MergePullRequest.graphql": "mutation MergePullRequest{a}\n",
                "query-Other.graphql": "query Other{b}\n",
            },
        )

    def test_a_third_minified_function(self):
        self.assertRefuses(CORE + MERGE + "z(`Third`,{document:`query Third{a}`});", "Third")

    def test_a_third_minified_function_without_a_merge(self):
        self.assertRefuses(CORE + "z(`Third`,{document:`query Third{a}`});", "Third")

    def test_one_minified_function_for_both_kinds(self):
        self.assertRefuses(CORE + "q(`MergePullRequest`,{document:`mutation MergePullRequest{a}`});", "MergePullRequest")

    def test_minified_mutation_holding_a_query(self):
        self.assertRefuses(CORE + MERGE + "m(`Other`,{document:`query Other{a}`});", "Other")

    def test_minified_document_under_another_name(self):
        self.assertRefuses(CORE + "q(`Other`,{document:`query Another{a}`});", "Other")

    def test_readable_mutation_holding_a_query(self):
        self.assertRefuses('mutation("Named", {\n  document: "query Named{a}"\n});', "Named")

    def test_readable_kinds(self):
        code, output, documents = extract(
            'query$1("Named", {\n  document: "query Named($a:Int){b}"\n});'
            'mutation("Change", {\n  document: "mutation Change{b}"\n});'
        )
        self.assertEqual(code, 0, output)
        self.assertEqual(
            documents,
            {"query-Named.graphql": "query Named($a:Int){b}\n", "mutation-Change.graphql": "mutation Change{b}\n"},
        )


# T3 Code's GitHubGraphQlAuth, as each kind of bundle spells it.
MINIFIED_COST = "e=t.replace(/^query \\w+(?:\\([^{}]*\\))?\\{/,`$&rateLimit{cost} `);"
READABLE_COST = "query = query.replace(/^query \\w+(?:\\([^{}]*\\))?\\{/, '$&rateLimit{cost} ');\n"
TEMPLATE = "q(`Built`,{document:{variables:[{name:'a',body:'Int'}],selections:[{name:'b',body:[]}],fragments:[]}});"


class RateLimitCost(unittest.TestCase):
    """Where the bundle adds `rateLimit{cost}` to each query it sends, the written queries carry it
    and the mutations don't."""

    def test_minified_bundle_with_the_replacement(self):
        code, output, documents = extract(MINIFIED_COST + CORE + MERGE + TEMPLATE)
        self.assertEqual(code, 0, output)
        self.assertIn("queries with rateLimit{cost}", output)
        self.assertEqual(
            documents,
            {
                "query-PullRequestCore.graphql": "query PullRequestCore{rateLimit{cost} a}\n",
                "mutation-MergePullRequest.graphql": "mutation MergePullRequest{a}\n",
                "query-Built.graphql": "query Built($a:Int){rateLimit{cost} b}\n",
            },
        )

    def test_minified_bundle_without_the_replacement(self):
        code, output, documents = extract(CORE + MERGE + TEMPLATE)
        self.assertEqual(code, 0, output)
        self.assertNotIn("rateLimit", output)
        self.assertEqual(
            documents,
            {
                "query-PullRequestCore.graphql": "query PullRequestCore{a}\n",
                "mutation-MergePullRequest.graphql": "mutation MergePullRequest{a}\n",
                "query-Built.graphql": "query Built($a:Int){b}\n",
            },
        )

    def test_readable_bundle_with_the_replacement(self):
        for cost in (READABLE_COST, READABLE_COST.replace("'", '"')):
            with self.subTest(cost=cost):
                self.assertReadableCosted(cost)

    def assertReadableCosted(self, cost):
        code, output, documents = extract(
            cost
            + 'query$1("Named", {\n  document: "query Named($a:[Int!]){b}"\n});'
            + 'mutation("Change", {\n  document: "mutation Change($a:Int){b}"\n});'
        )
        self.assertEqual(code, 0, output)
        self.assertEqual(
            documents,
            {
                "query-Named.graphql": "query Named($a:[Int!]){rateLimit{cost} b}\n",
                "mutation-Change.graphql": "mutation Change($a:Int){b}\n",
            },
        )


def minified(text):
    """A minified bundle whose `Other` query holds `text` as written in JavaScript source."""
    return CORE + "q(`Other`,{document:`query Other{a(b:\"" + text + "\")}`});"


class JavaScriptEscapes(unittest.TestCase):
    """Each escape decodes as JavaScript decodes it, or the script refuses it."""

    def assertDecodes(self, text, value):
        code, output, documents = extract(minified(text))
        self.assertEqual(code, 0, output)
        self.assertEqual(documents.get("query-Other.graphql"), f'query Other{{a(b:"{value}")}}\n')

    def assertRefuses(self, text, message):
        code, output, documents = extract(minified(text))
        self.assertNotEqual(code, 0, output)
        self.assertIn(message, output)
        self.assertEqual(documents, {})

    def test_code_points_with_leading_zeros(self):
        self.assertDecodes("\\u{41}\\u{0000000000041}\\u{1F389}", "AA\U0001f389")

    def test_code_point_past_unicode(self):
        self.assertRefuses("\\u{110000}", "bad \\u escape")

    def test_short_escapes(self):
        self.assertRefuses("\\u12", "bad \\u escape")
        self.assertRefuses("\\x4", "bad \\x escape")

    def test_line_continuations(self):
        self.assertDecodes("a\\\nb\\\r\nc\\\rd\\\u2028e\\\u2029f", "abcdef")

    def test_template_line_ends_become_line_feeds(self):
        self.assertDecodes("a\r\nb\rc", "a\nb\nc")

    def test_null(self):
        self.assertDecodes("a\\0b", "a\0b")

    def test_octal(self):
        for escape in ("\\00", "\\01", "\\1", "\\7", "\\8", "\\9"):
            with self.subTest(escape=escape):
                self.assertRefuses("a" + escape, "unsupported escape")


if __name__ == "__main__":
    unittest.main()
