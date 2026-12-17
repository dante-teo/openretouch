"""Partition ordinary unittest discovery without excluding future test modules."""
import argparse
from pathlib import Path
import unittest


def cases(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from cases(item)
        else:
            yield item


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('tier', choices=('fast', 'integration'))
    parser.add_argument('--list', action='store_true')
    args = parser.parse_args()
    loader = unittest.TestLoader()
    tests = loader.discover(str(Path(__file__).resolve().parent), pattern='test_*.py')
    if loader.errors:
        parser.error('\n'.join(loader.errors))
    selected = unittest.TestSuite(test for test in cases(tests)
                                  if getattr(test, 'integration', False) == (args.tier == 'integration'))
    if not selected.countTestCases():
        parser.error('no tests discovered')
    if args.list:
        for test in selected:
            print(test.id())
    else:
        return not unittest.TextTestRunner().run(selected).wasSuccessful()


if __name__ == '__main__':
    raise SystemExit(main())
