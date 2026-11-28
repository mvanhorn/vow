import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("runtime", Path(__file__).resolve().parents[1] / "runtime.py")
runtime = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runtime)


class RuntimeTests(unittest.TestCase):
    def setUp(self):
        self.samples = {name: {"vow": [1] * 15, "rust": [2] * 15, "go": [2] * 15}
                        for name in runtime.WORKLOADS}

    def test_entire_suite_and_individual_workloads(self):
        self.assertEqual(runtime.evaluate(self.samples)["host_verdict"], "won")
        self.samples["fib"]["rust"] = [0.8] * 15
        self.assertEqual(runtime.evaluate(self.samples)["host_verdict"], "lost")

    def test_individual_tie_fails_even_when_suite_wins(self):
        self.samples["sort"]["go"] = [1] * 15
        result = runtime.evaluate(self.samples)
        self.assertEqual(result["measured_suite"]["go"], "won")
        self.assertEqual(result["host_verdict"], "tied")

    def test_missing_is_unproven(self):
        del self.samples["http"]
        result = runtime.evaluate(self.samples)
        self.assertEqual(result["missing_workloads"], ["http"])
        self.assertEqual(result["host_verdict"], "unproven")

    def test_exact_margin_and_touching_quartiles(self):
        vow = runtime.summarize([98] * 15)
        self.assertEqual(runtime.compare(vow, runtime.summarize([100] * 15)), "won")
        self.assertEqual(runtime.compare(vow, runtime.summarize([98] * 5 + [102] * 10)), "tied")

    def test_invalid_samples(self):
        for invalid in ([1] * 14, [1] * 14 + [float("nan")], [True] * 15):
            with self.assertRaises(ValueError):
                runtime.summarize(invalid)
