# ruff: noqa: PT009 - stdlib unittest without pytest; approval in lint-suppressions.toml
"""The api/ descriptions follow the Python sources that define them."""

import json
import unittest

import gen_api


class GenApiTests(unittest.TestCase):
    def test_the_provider_env_keys_come_from_render(self):
        description = gen_api.provider_env()
        self.assertEqual(description["keys"], ["PROVIDER_ID", "ROLE", "UNIX_SOCKET"])
        self.assertEqual(description["file"], "provider.env")
        self.assertEqual(description["default_role"], "speech")

    def test_the_ie115_frames_and_errors_come_from_the_dialect(self):
        description = gen_api.wire_ie115()
        frames = description["frame_types"]
        self.assertEqual(frames["SESSION_UPDATE"], "session.update")
        self.assertEqual(frames["INPUT_AUDIO_CLEAR"], "input_audio_buffer.clear")
        self.assertEqual(description["pcm_rate"], 24_000)
        self.assertEqual(
            description["error_codes"]["out_of_memory"], ["server_error", "out_of_memory"]
        )

    def test_the_committed_descriptions_are_current(self):
        for name, text in gen_api.descriptions().items():
            committed = (gen_api.API / name).read_text()
            self.assertEqual(json.loads(committed), json.loads(text), name)
            self.assertEqual(committed, text, f"{name} is stale: run `make api`")


if __name__ == "__main__":
    unittest.main()
