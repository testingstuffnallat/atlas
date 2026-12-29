from pathlib import Path
import sys
import unittest

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))

import prepare_release_ci


class PrepareReleaseCiTests(unittest.TestCase):
    def test_absent_release_tag_skips_validation(self):
        prepare_release_ci.validate_release_tag("1.4.0-beta.1", {})

    def test_matching_release_tag_passes_validation(self):
        prepare_release_ci.validate_release_tag(
            "1.4.0-beta.1", {"RELEASE_TAG": "v1.4.0-beta.1"}
        )

    def test_mismatching_release_tag_fails_validation(self):
        with self.assertRaisesRegex(
            RuntimeError, "Release tag must match Cargo.toml version v1.4.0-beta.1"
        ):
            prepare_release_ci.validate_release_tag(
                "1.4.0-beta.1", {"RELEASE_TAG": "v1.4.0-beta.2"}
            )


if __name__ == "__main__":
    unittest.main()
