# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""Every modelctl call that can prompt says --assume-yes, here and in the whole tree."""

import unittest

import modelctl_assume_yes as gate


def lines(path: str, text: str) -> list[int]:
    return [number for number, _ in gate.scan(path, text)]


class ScanTests(unittest.TestCase):
    def test_a_prompting_shell_call_without_the_flag_is_caught(self):
        for call in (
            "modelctl use-engine cpu",
            'modelctl set --package streaming="true"',
            '"$MODELCTL" use-model "$MODEL"',
            "sudo myna-whisper.whisper use-engine --auto",
            "    $cmd unset key",
        ):
            self.assertEqual(lines("hook.sh", call + "\n"), [1], call)

    def test_the_flag_anywhere_on_the_call_clears_it(self):
        self.assertEqual(lines("h", "modelctl use-engine cpu --assume-yes --verbose\n"), [])
        self.assertEqual(lines("h", "modelctl use-model x \\\n    --assume-yes\n"), [])

    def test_calls_that_never_prompt_are_spared(self):
        for call in ("modelctl status --format=json", "modelctl get", "modelctl prune-cache"):
            self.assertEqual(lines("h", call + "\n"), [], call)

    def test_a_hint_in_an_error_message_and_a_comment_are_spared(self):
        self.assertEqual(lines("s", 'x="${DIR:?try: myna-x.x use-model small}"\n'), [])
        self.assertEqual(lines("s", "# modelctl use-engine cpu\n"), [])

    def test_a_marked_call_is_spared_with_its_reason(self):
        text = "# modelctl-prompts: proves the prompt cannot hang\nmodelctl use-engine cpu\n"
        self.assertEqual(lines("s", text), [])

    def test_a_python_argv_list_without_the_flag_is_caught(self):
        bad = 'run([cli, "use-model", name])\n'
        good = 'run([cli, "use-model", name, "--assume-yes"])\n'
        self.assertEqual(lines("src/x.py", bad), [1])
        self.assertEqual(lines("src/x.py", good), [])
        self.assertEqual(lines("tests/test_x.py", bad), [])


class TreeTests(unittest.TestCase):
    def test_the_gate_and_its_test_are_not_scanned(self):
        text = "modelctl use-engine cpu\n"
        for path in gate.SELF:
            self.assertEqual(gate.scan_tree([path]), [], path)
        self.assertEqual(len(gate.scan("other.sh", text)), 1)

    def test_no_modelctl_call_in_the_tree_can_prompt_without_the_flag(self):
        hits = gate.scan_tree()
        self.assertEqual(hits, [], "\n".join(f"{p}:{n}: {line}" for p, n, line in hits))


if __name__ == "__main__":
    unittest.main()
