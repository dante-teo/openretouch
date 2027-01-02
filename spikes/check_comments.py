from html import unescape
from html.parser import HTMLParser
from io import StringIO
from pathlib import Path
import re
import subprocess
import sys
import tokenize


def python_lines(source):
    for token in tokenize.generate_tokens(StringIO(source).readline):
        if token.type == tokenize.COMMENT:
            if token.start != (1, 0) or not token.string.startswith('#!'):
                yield token.start[0]


DOUBLE = r'"(?:\\.|[^"\\])*"'
SINGLE = r"'(?:\\.|[^'\\])*'"
BLOCK = r'/\*.*?(?:\*/|\Z)'
LINE = r'//[^\n]*'
RUST = re.compile(
    r'\A#!(?!(?:\s|//[^\n]*|/\*.*?\*/)*+\[)[^\n]*|'
    r'r(#*)".*?"\1|' + DOUBLE + r"|'(?:\\.|[^'\\])'|" + LINE + '|' + BLOCK, re.S)
JS_REGEX = re.compile(r'/(?![*/])(?:\\.|\[(?:\\.|[^\]\\])*\]|[^/\n\\\[])+/[a-z]*')
JS = re.compile('|'.join([DOUBLE, SINGLE, LINE, BLOCK, r'[\w$]+|=>|\+\+|--|\S']), re.S)
REGEX_PREFIX = set('=(:,!;?{[~+-*/%&|^<>') | {
    '=>', 'return', 'throw', 'case', 'typeof', 'void', 'delete', 'yield', 'await', 'in', 'of',
}
TEMPLATE = re.compile(r'\\.|`|\$\{', re.S)
CSS = re.compile('|'.join([DOUBLE, SINGLE, BLOCK, r'url\((?:\\.|[^"\'()\\])*\)']), re.S | re.I)


def code_lines(source, pattern):
    offset = 0
    templates = []
    regex_allowed = True
    while match := pattern.search(source, offset):
        offset = match.end()
        if pattern is TEMPLATE:
            if match[0] == '`':
                templates.pop()
                regex_allowed = False
                pattern = JS
            elif match[0] == '${':
                templates[-1] = 1
                regex_allowed = True
                pattern = JS
            continue
        if pattern is JS and not match[0].startswith(('//', '/*')):
            if match[0] == '/' and regex_allowed and (literal := JS_REGEX.match(source, match.start())):
                offset = literal.end()
                regex_allowed = False
                continue
            regex_allowed = match[0] in REGEX_PREFIX
            if match[0] == '`':
                templates.append(0)
                pattern = TEMPLATE
            elif templates and match[0] in ('{', '}'):
                templates[-1] += 1 if match[0] == '{' else -1
                if not templates[-1]:
                    pattern = TEMPLATE
        if not match.group().startswith(('//', '/*')):
            continue
        yield source.count('\n', 0, match.start()) + 1
        if pattern is RUST and match.group().startswith('/*'):
            depth = 1
            for delimiter in re.finditer(r'/\*|\*/', source[match.start()+2:]):
                depth += 1 if delimiter.group() == '/*' else -1
                if not depth:
                    offset = match.start() + 2 + delimiter.end()
                    break


SHELL = re.compile('|'.join([
    r'\\.', r'"', r"'[^']*'", r'\$\(|[()]',
    r'''(?<!<)<<(-?)[ \t]*('[^']*'|"[^"]*"|(?:\\.|[^\s;|&()<>\\])+)''',
    r'(?<![^\s;|&()<>])\#[^\n]*', r'\n',
]), re.S)
SHELL_STRING = re.compile(r'\\.|"|\$\(', re.S)


def shell_lines(source):
    offset = 0
    pending = []
    pattern = SHELL
    parents = []
    while match := pattern.search(source, offset):
        offset = match.end()
        if match[0] == '"':
            pattern = SHELL_STRING if pattern is SHELL else SHELL
        elif match[0] in ('$(', '('):
            parents.append(pattern)
            pattern = SHELL
        elif match[0] == ')' and parents:
            pattern = parents.pop()
        elif pattern is SHELL_STRING:
            continue
        elif match[2]:
            word = match[2]
            name = word[1:-1] if word.startswith(("'", '"')) else re.sub(r'\\(.)', r'\1', word)
            pending.append((match[1], re.escape(name)))
        elif match[0] == '\n':
            for strip, name in pending:
                end = re.compile(('^\\t*' if strip else '^') + name + '$', re.M)
                marker = end.search(source, offset)
                if not marker:
                    continue
                offset = marker.end() + 1
            pending.clear()
        elif match[0].startswith('#') and (match.start() or not source.startswith('#!')):
            yield source.count('\n', 0, match.start()) + 1


ATTRIBUTE = re.compile(r'''([^\s=/>]+)(?:\s*=\s*("[^"]*"|'[^']*'|[^\s>]+))?''')


class Page(HTMLParser):
    def __init__(self):
        super().__init__()
        self.lines = []
        self.pattern = None

    def handle_comment(self, data):
        self.lines.append(self.getpos()[0])

    def handle_starttag(self, tag, attrs):
        raw = self.get_starttag_text()
        for attr in ATTRIBUTE.finditer(raw, 1 + len(tag)):
            name = attr[1].lower()
            pattern = CSS if name == 'style' else JS if name.startswith('on') else None
            if pattern and attr[2]:
                value = attr[2][1:-1] if attr[2][0] in ("'", '"') else attr[2]
                start = self.getpos()[0] + raw.count('\n', 0, attr.start(2))
                decoded = [unescape(part) for part in value.split('\n')]
                positions = [start + i for i, part in enumerate(decoded)
                             for _ in range(part.count('\n') + 1)]
                for line in code_lines('\n'.join(decoded), pattern):
                    self.lines.append(positions[line - 1])
        self.pattern = {'script': JS, 'style': CSS}.get(tag)

    def handle_endtag(self, tag):
        self.pattern = None

    def handle_data(self, data):
        if self.pattern:
            for line in code_lines(data, self.pattern):
                self.lines.append(self.getpos()[0] + line - 1)


def html_lines(source):
    page = Page()
    page.feed(source)
    page.close()
    return page.lines


CHECKS = {
    '.rs': lambda source: code_lines(source, RUST),
    '.py': python_lines,
    '.sh': shell_lines,
    '.bash': shell_lines,
    '.html': html_lines,
    '.js': lambda source: code_lines(re.sub(r'\A#![^\n]*', '', source), JS),
    '.css': lambda source: code_lines(source, CSS),
}


INTERPRETER = re.compile(
    rb'^#!\s*(?:\S*/)?(?:env\s+(?:-S\s+)?)?(bash|sh|python[\d.]*|node|nodejs)(?:\s|$)')


def script_checker(path):
    with path.open('rb') as stream:
        match = INTERPRETER.match(stream.readline(256))
    if match:
        if match[1].startswith(b'python'):
            return python_lines
        if match[1].startswith(b'node'):
            return CHECKS['.js']
        return shell_lines


def main(paths):
    failed = False
    for path in paths:
        if check := CHECKS.get(path.suffix.lower()) or script_checker(path):
            for line in check(path.read_text(encoding='utf-8')):
                print(f'{path}:{line}: comments are not allowed', file=sys.stderr)
                failed = True
    return int(failed)


if __name__ == '__main__':
    if sys.argv[1:]:
        sys.exit(main(map(Path, sys.argv[1:])))
    files = subprocess.check_output(['git', 'ls-files', '-z'], text=True)
    sys.exit(main(path for path in map(Path, files.split('\0')) if path.is_file()))
