from importlib.machinery import SourceFileLoader
from importlib.util import spec_from_loader, module_from_spec
import sys
import unittest

loader = SourceFileLoader("mint_greeter_choice", "scripts/vm-fixtures/mint-greeter-choice.py")
spec = spec_from_loader(loader.name, loader)
module = module_from_spec(spec)
sys.modules[loader.name] = module
loader.exec_module(module)
HEAD = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n"
REGION = (85, 270, 460, 580)

def word(name, x, y, w=45, h=15, block=1):
    return f"5\t1\t{block}\t1\t1\t1\t{x}\t{y}\t{w}\t{h}\t98\t{name}\n"

class GreeterChoiceTests(unittest.TestCase):
    def test_selects_two_explicit_rows(self):
        data = HEAD + word("Melania", 120, 330, 55) + word("Native", 183, 331, block=2)
        data += word("Melania", 120, 375, 55) + word("Labwc", 183, 375, block=3)
        data += word("Melania", 670, 330, 55) + word("Native", 735, 330)
        self.assertEqual(module.candidates(data, "native", REGION), [(174, 338)])
        self.assertEqual(module.candidates(data, "labwc", REGION), [(174, 382)])

    def test_does_not_join_different_rows_or_skip_words(self):
        data = HEAD + word("Melania", 120, 330, 55) + word("Native", 183, 350)
        data += word("Melania", 120, 390, 55) + word("Stock", 180, 390, 20) + word("Labwc", 208, 390)
        self.assertEqual(module.candidates(data, "native", REGION), [])
        self.assertEqual(module.candidates(data, "labwc", REGION), [])

    def test_exposes_duplicate_candidate_to_fail_closed(self):
        data = HEAD
        for y in (330, 390):
            data += word("Melania", 120, y, 55) + word("Native", 183, y)
        self.assertEqual(len(module.candidates(data, "native", REGION)), 2)

if __name__ == "__main__":
    unittest.main()
