import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

BASE = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "republish_helpers", BASE / "republish_helpers.py"
)
r = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r)


class MonoCecilRootTests(unittest.TestCase):
    def test_windows_and_custom_roots_are_searched(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            local = root / "LocalAppData"
            custom = root / "Custom Atlas"
            env = {"LOCALAPPDATA": str(local), "APPDATA": str(root / "Roaming")}
            roots = r.mono_cecil_roots([custom], env=env, home=root / "home")
            self.assertIn(custom / "tools", roots)
            self.assertIn(local / "Atlas/tools", roots)

    def test_pointer_custom_root_is_searched(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            roaming = root / "Roaming"
            custom = root / "Elsewhere"
            pointer = roaming / "Atlas/data-directory.json"
            pointer.parent.mkdir(parents=True)
            pointer.write_text(json.dumps({"data_directory": str(custom)}))
            roots = r.mono_cecil_roots(
                env={"APPDATA": str(roaming)}, home=root / "home"
            )
            self.assertIn(custom / "tools", roots)


if __name__ == "__main__":
    unittest.main()
