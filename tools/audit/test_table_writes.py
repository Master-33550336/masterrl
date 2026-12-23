import tempfile
import unittest
from pathlib import Path

import table_writes

BASE = "crates/mrl-server/src/modules"


def tree(case: unittest.TestCase, files: dict[str, str]) -> Path:
    tmp = tempfile.TemporaryDirectory()
    case.addCleanup(tmp.cleanup)
    root = Path(tmp.name)
    for rel, text in files.items():
        (root / BASE / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / BASE / rel).write_text(text)
    return root


def check(case: unittest.TestCase, files: dict[str, str]) -> list[str]:
    return table_writes.problems(table_writes.writes(tree(case, files)))


class TableWritesTest(unittest.TestCase):
    def test_a_second_module_writing_a_table_fails(self):
        found = check(
            self,
            {
                "wings/mod.rs": 'sqlx::query("INSERT INTO wings (id) VALUES ($1)")',
                "team/mod.rs": 'sqlx::query("UPDATE wings SET x = 1")',
            },
        )
        self.assertEqual(found, ["wings: written by team, wings"])

    def test_a_new_writer_of_a_shared_table_fails_with_its_line(self):
        found = check(
            self,
            {
                "jobs/a.rs": 'sqlx::query("UPDATE jobs SET state = $1")',
                "team/mod.rs": 'let x = 1;\nsqlx::query("UPDATE jobs SET resource_request = $1")',
            },
        )
        self.assertEqual(len(found), 1)
        self.assertIn(f"{BASE}/team/mod.rs:2: team writes jobs", found[0])

    def test_reads_locks_upserts_comments_and_tests_pass(self):
        found = check(
            self,
            {
                "jobs/a.rs": 'sqlx::query("UPDATE jobs SET state = $1")',
                "team/mod.rs": (
                    'sqlx::query("SELECT * FROM jobs FOR UPDATE SKIP LOCKED");\n'
                    'sqlx::query("INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET a = 1");\n'
                    '// UPDATE jobs SET x = 1\n'
                    '#[cfg(test)]\nmod tests { fn t() { "UPDATE jobs SET x = 1"; } }\n'
                ),
                "team/integration_tests.rs": '"DELETE FROM jobs"',
            },
        )
        self.assertEqual(found, [])

    def test_the_repository_passes(self):
        root = Path(__file__).resolve().parents[2]
        self.assertEqual(table_writes.problems(table_writes.writes(root)), [])


if __name__ == "__main__":
    unittest.main()
