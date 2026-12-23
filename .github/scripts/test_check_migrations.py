import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "check", Path(__file__).with_name("check-migrations.py")
)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

BASE = ["17004_jobs.sql", "49002_experiment_decisions.sql"]
DB = "on:\n  pull_request:\njobs:\n  a:\n    services:\n      postgres:\n"
FILTERED = (
    "on:\n  pull_request:\n    paths: [crates/**]\njobs:\n  a:\n    services:\n      postgres:\n"
)


def run(changes, files, workflows=None):
    return check.problems(BASE, changes, files.__getitem__, workflows or {"ci-a.yml": DB})


class MigrationRules(unittest.TestCase):
    def test_a_new_additive_migration_after_the_newest_passes(self):
        files = {"m/51140_notes.sql": "CREATE TABLE notes (id uuid);\n-- DROP TABLE x\n"}
        self.assertEqual(run([("A", "m/51140_notes.sql")], files), [])

    def test_applied_migrations_never_change(self):
        found = run([("M", "m/17004_jobs.sql"), ("D", "m/49002_experiment_decisions.sql")], {})
        self.assertEqual(len(found), 2)
        self.assertIn("never change", found[0])

    def test_numbers_sort_after_the_base(self):
        found = run([("A", "m/21007_fix.sql")], {"m/21007_fix.sql": "SELECT 1;"})
        self.assertEqual(
            found, ["21007_fix.sql: number it after 49002, the newest on the base branch"]
        )

    def test_non_additive_steps_need_a_contract_note(self):
        for sql in (
            "ALTER TABLE a DROP COLUMN b;",
            "ALTER TABLE a RENAME TO b;",
            "ALTER TABLE a ALTER COLUMN b TYPE text;",
            "ALTER TABLE a ALTER COLUMN b SET NOT NULL;",
            "drop table a;",
        ):
            found = run([("A", "m/51141_x.sql")], {"m/51141_x.sql": sql})
            self.assertEqual(len(found), 1, sql)
            self.assertIn("not additive", found[0])
            ok = run(
                [("A", "m/51141_x.sql")], {"m/51141_x.sql": "-- contract: unused since 1.1\n" + sql}
            )
            self.assertEqual(ok, [], sql)

    def test_shared_tables_need_every_db_suite(self):
        files = {"m/51142_x.sql": "ALTER TABLE job_attempts ADD COLUMN note text;"}
        workflows = {
            "ci-a.yml": DB,
            "ci-b.yml": FILTERED,
            "ci-ui.yml": FILTERED.replace("postgres", "x"),
        }
        found = run([("A", "m/51142_x.sql")], files, workflows)
        self.assertEqual(
            found,
            ["ci-b.yml: a shared-table migration must run every DB suite; remove its paths filter"],
        )
        files = {"m/51142_x.sql": "CREATE TABLE job_notes (id uuid);"}
        self.assertEqual(run([("A", "m/51142_x.sql")], files, workflows), [])

    def test_the_current_workflows_run_every_db_suite_on_every_pull_request(self):
        root = Path(__file__).parents[1] / "workflows"
        workflows = {p.name: p.read_text() for p in root.glob("*.yml")}
        self.assertEqual(
            [w for w, t in workflows.items() if "postgres" in t and check.path_filtered(t)], []
        )


if __name__ == "__main__":
    unittest.main()
