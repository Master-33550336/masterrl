import tempfile
import unittest
from pathlib import Path

import names_check

NAMES = """# Frozen names v1
## Tables
- `runs`
- `job_attempts`
## Agent commands
- `LaunchAttempt`
## Failure classes
- `OOM`
"""


def temp_dir(case: unittest.TestCase) -> Path:
    tmp = tempfile.TemporaryDirectory()
    case.addCleanup(tmp.cleanup)
    return Path(tmp.name)


def main_folder(case: unittest.TestCase, plan: str) -> Path:
    root = temp_dir(case)
    (root / "docs/architecture").mkdir(parents=True)
    (root / "docs/implementation").mkdir(parents=True)
    (root / "docs/architecture/names-frozen-v1.md").write_text(NAMES)
    (root / "docs/implementation/wave-01.md").write_text(plan)
    return root


class NamesCheckTest(unittest.TestCase):
    def test_frozen_names_pass(self):
        plan = "Writes the `runs` and `job_attempts` tables.\nSends the `LaunchAttempt` command.\n"
        self.assertEqual(names_check.main([str(main_folder(self, plan))]), 0)

    def test_unfrozen_table_and_command_are_flagged(self):
        plan = "Adds the `run_attempt` table.\nok line\nNew command `StartJob`.\n"
        problems = names_check.check(main_folder(self, plan))
        self.assertEqual(
            problems,
            [
                "docs/implementation/wave-01.md:1: table `run_attempt` is not frozen",
                "docs/implementation/wave-01.md:3: command `StartJob` is not frozen",
            ],
        )
        self.assertEqual(names_check.main([str(main_folder(self, plan))]), 1)

    def test_names_without_table_or_command_context_are_ignored(self):
        plan = "The `data_prep` task uses `SecretStore`.\n"
        self.assertEqual(names_check.check(main_folder(self, plan)), [])

    def test_v1_1_names_are_frozen_too(self):
        root = main_folder(self, "Writes the `team_requests` table.\n")
        self.assertEqual(len(names_check.check(root)), 1)
        v11 = "# Frozen names v1.1\n## Tables\n- `team_requests`\n## Agent commands\n"
        (root / "docs/architecture/names-frozen-v1.1.md").write_text(v11)
        self.assertEqual(names_check.check(root), [])


OPENAPI = """openapi: 3.1.0
paths:
  /api/v1/runs:
    get:
    post:
{extra}components:
  schemas:
    get:
"""


def repo(case: unittest.TestCase, extra: str, frozen: list[str]) -> Path:
    root = temp_dir(case)
    (root / "openapi").mkdir()
    (root / "openapi/mrl-api-v1.yaml").write_text(OPENAPI.format(extra=extra))
    (root / "tools/audit").mkdir(parents=True)
    (root / names_check.SNAPSHOT).write_text("# header\n" + "\n".join(frozen) + "\n")
    return root


class OpenapiCheckTest(unittest.TestCase):
    RUNS = ("GET /api/v1/runs", "POST /api/v1/runs")
    EXPORT = "POST /api/v1/model-versions/{mv}:export"
    OLD = "  /api/v1/gguf/{mv}/exports:\n    post:\n"
    NEW = "  /api/v1/model-versions/{mv}:export:\n    post:\n"

    def test_frozen_operations_pass(self):
        root = repo(self, self.NEW, [*self.RUNS, self.EXPORT])
        self.assertEqual(names_check.main(["--openapi", str(root)]), 0)

    def test_new_and_missing_operations_are_flagged(self):
        root = repo(self, "  /api/v1/runs/{run}:\n    delete:\n", [*self.RUNS, "GET /healthz"])
        self.assertEqual(
            names_check.check_openapi(root),
            [
                "DELETE /api/v1/runs/{run}: not frozen (names-frozen v1.1; a new path needs an "
                "ADR and tools/audit/frozen-api-v1.1.txt)",
                "GET /healthz: frozen in v1.1 but not built",
            ],
        )

    def test_old_route_only_until_its_replacement_is_built(self):
        root = repo(self, self.OLD, [*self.RUNS, self.EXPORT])
        self.assertEqual(names_check.check_openapi(root), [])
        root = repo(self, self.OLD + self.NEW, [*self.RUNS, self.EXPORT])
        self.assertEqual(
            names_check.check_openapi(root),
            [
                "POST /api/v1/gguf/{mv}/exports: not frozen (names-frozen v1.1; a new path "
                "needs an ADR and tools/audit/frozen-api-v1.1.txt)"
            ],
        )


if __name__ == "__main__":
    unittest.main()
