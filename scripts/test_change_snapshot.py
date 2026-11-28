"""Exercise the snapshot transaction against the compiled CLI (set VOW to override)."""
import copy
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from change_snapshot import apply, plan


class CheckedRename(unittest.TestCase):
    def test_apply_isolated_tree_and_reject_stale_or_modified_plan(self):
        vow = Path(os.environ.get("VOW", "target/debug/vow")).resolve(strict=True)
        with tempfile.TemporaryDirectory() as base:
            root = Path(base)
            project, captured = root / "project", root / "captured"
            project.mkdir()
            captured.mkdir()
            code = 'fn answer() -> Int { 42 }\nfn main() uses io { print(answer()); print("answer") }\n'
            main = project / "main.vow"
            main.write_text(code)
            reviewed = plan(vow, project, captured, "main::main::answer", "count")
            result = apply(vow, project, reviewed)
            try:
                self.assertEqual((result / "main.vow").read_text(), code.replace("answer()", "count()"))
                self.assertEqual(main.read_text(), code)
            finally:
                shutil.rmtree(result)

            altered = copy.deepcopy(reviewed)
            altered["rename"]["edits"].clear()
            with self.assertRaisesRegex(ValueError, "stale or altered"):
                apply(vow, project, altered)
            main.write_text(code + "// changed after review\n")
            with self.assertRaisesRegex(ValueError, "stale or altered"):
                apply(vow, project, reviewed)


if __name__ == "__main__":
    unittest.main()
