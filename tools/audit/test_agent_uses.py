import tempfile
import unittest
from pathlib import Path

import agent_uses


def tree(case: unittest.TestCase, files: dict[str, str]) -> Path:
    tmp = tempfile.TemporaryDirectory()
    case.addCleanup(tmp.cleanup)
    root = Path(tmp.name)
    for rel, text in files.items():
        path = root / agent_uses.SERVER / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    return root


class AgentUsesTest(unittest.TestCase):
    def test_listed_files_tests_and_names_pass(self):
        root = tree(
            self,
            {
                "modules/rl/archive.rs": "use mrl_agent::janitor::KEEP;\n",
                "modules/nodes/integration_tests.rs": "use mrl_agent::x;\n",
                "modules/nodes/commands.rs": 'const T: &str = "mrl_agent_commands";\n'
                "#[cfg(test)]\nmod tests {\n    use mrl_agent::y;\n}\n",
            },
        )
        self.assertEqual(agent_uses.uses(root), [])

    def test_new_use_is_flagged(self):
        root = tree(self, {"modules/jobs/mod.rs": "// mrl_agent\nuse mrl_agent::exec;\n"})
        self.assertEqual(
            agent_uses.uses(root),
            ["crates/mrl-server/src/modules/jobs/mod.rs:2: uses mrl_agent outside ADR-041"],
        )

    def test_repository_passes(self):
        self.assertEqual(agent_uses.uses(Path(__file__).resolve().parents[2]), [])


if __name__ == "__main__":
    unittest.main()
