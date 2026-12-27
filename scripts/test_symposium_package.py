# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0
# cSpell: ignore followlinks NOSYSTEM

"""Check that the Slint crate's file list includes the Symposium manifest and skills."""

import os
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CRATE = ROOT / "api/rs/slint"
SKILLS = ROOT / "ai-plugins/skills"


def files(root):
    return {
        (Path(directory) / name).relative_to(root)
        for directory, _, names in os.walk(root, followlinks=True)
        for name in names
    }


def run(args, cwd):
    # Git's repository-routing variables override the subprocess cwd.
    env = {
        key: value for key, value in os.environ.items() if not key.startswith("GIT_")
    }
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    result = subprocess.run(
        args, cwd=cwd, env=env, capture_output=True, text=True, check=False
    )
    if result.returncode:
        raise AssertionError(f"{args} failed:\n{result.stdout}{result.stderr}")
    return result


class SymposiumPackageTests(unittest.TestCase):
    def test_crate_file_list_includes_skills_and_existing_files(self):
        result = run(
            ["cargo", "package", "-p", "slint", "--list", "--allow-dirty", "--locked"],
            ROOT,
        )
        packaged = set(result.stdout.splitlines())
        self.assertIn("Symposium.toml", packaged)
        expected_skills = {f"skills/{path.as_posix()}" for path in files(SKILLS)}
        self.assertTrue(expected_skills, "no source skills found")
        self.assertTrue(expected_skills <= packaged, expected_skills - packaged)
        tracked = run(["git", "ls-files", "-z", "api/rs/slint"], ROOT)
        expected_existing = {
            Path(path).relative_to(CRATE.relative_to(ROOT)).as_posix()
            for path in tracked.stdout.split("\0")
            if path and not (ROOT / path).is_dir()
        }
        self.assertTrue(expected_existing <= packaged, expected_existing - packaged)


if __name__ == "__main__":
    unittest.main()
