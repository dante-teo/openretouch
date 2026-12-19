from contextlib import redirect_stderr
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('check_comments', ROOT / 'spikes/check_comments.py')
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)


class CommentTests(unittest.TestCase):
    def test_rust(self):
        source = r"""#![allow(dead_code)]
//! module
/// docs
fn borrow<'a>(x: &'a str) {
    let quote = '"';
    let url = br##""# /* // "##;
    let text = "escaped \" //"; // inline
    /** nested /* block */
        end */ let x = 1; /* another */
}
"""
        self.assertEqual(list(checker.CHECKS['.rs'](source)), [2, 3, 7, 8, 9])

    def test_shell(self):
        source = """#!/bin/bash
echo "$#" ${#name} ${name##*/} foo#bar '#' \\# # inline
cat <<'END'
# literal
END
# standalone
"""
        self.assertEqual(list(checker.shell_lines(source)), [2, 6])

    def test_page(self):
        source = r"""<input accept="image/*"><!-- hidden -->
<style>
#id { content: "/*"; background: url(https://example.com); } /* css */
</style><script>
const url = `https://example.com`;
const token = /https?:\/\//;
const half = x / 2; // js
/* more
   js */
const text = `// ${value /* inside */} /*`;
</script>"""
        self.assertEqual(checker.html_lines(source), [1, 3, 7, 8, 10])

    def test_report(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as folder:
            path = Path(folder) / 'example.py'
            path.write_text('#!/usr/bin/env python3\nvalue = "# literal"\n')
            self.assertEqual(checker.main([path]), 0)
            path.write_text('value = 1 # inline\n# standalone\n')
            errors = io.StringIO()
            with redirect_stderr(errors):
                self.assertEqual(checker.main([path]), 1)
            self.assertEqual(errors.getvalue().splitlines(), [
                f'{path}:1: comments are not allowed',
                f'{path}:2: comments are not allowed',
            ])

    def test_shell_substitutions_and_delimiters(self):
        source = '''value="$(
  echo ok # inline
)"
cat <<'END-MARKER'
# literal
END-MARKER
# standalone
'''
        self.assertEqual(list(checker.shell_lines(source)), [2, 7])

    def test_js_slashes(self):
        source = """const value = {valueOf: () => 4} / 2; // divide
const f = () => /[/*]/;
"""
        self.assertEqual(list(checker.CHECKS['.js'](source)), [1])

    def test_attribute_lines(self):
        source = """<button
 title="onclick='/* literal */'"
 style="color:red; /* CSS comment */"
 onclick="run();&#10;
 /* JS comment */ run()">Go</button>"""
        self.assertEqual(checker.html_lines(source), [3, 5])

    def test_inner_attribute(self):
        self.assertEqual(list(checker.CHECKS['.rs']('#! [allow(dead_code)] // inline')), [1])

    def test_url_escapes(self):
        source = r'body { background: url(https://example.com/a\(b\)/*); }'
        self.assertEqual(list(checker.CHECKS['.css'](source)), [])

    def test_extensionless_script(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as folder:
            path = Path(folder) / 'example'
            path.write_text('#!/usr/bin/env bash\n# standalone\n')
            errors = io.StringIO()
            with redirect_stderr(errors):
                self.assertEqual(checker.main([path]), 1)
            self.assertEqual(errors.getvalue(), f'{path}:2: comments are not allowed\n')
