"""CI contract for every supported stored-setups version (make test-dev).

Uses the host's python3-jsonschema, also installed on the CI/test box.
The schema describes storage shape, not runtime topology or provider validity.
"""

import json
import unittest
from pathlib import Path

from jsonschema import Draft7Validator

ROOT = Path(__file__).resolve().parents[1]
STORE = ROOT / "client" / "myna-graphs"


class GraphsSchemaTests(unittest.TestCase):
    def test_versioned_fixtures(self):
        schema = json.loads((STORE / "schemas" / "graphs.schema.json").read_text())
        Draft7Validator.check_schema(schema)
        validator = Draft7Validator(schema)
        fixtures = STORE / "tests" / "fixtures"
        supported = {branch["properties"]["version"]["const"] for branch in schema["oneOf"]}
        covered = set()
        for path in sorted(fixtures.glob("*.json")):
            with self.subTest(fixture=path.name):
                document = json.loads(path.read_text())
                if path.stem.startswith("v"):
                    validator.validate(document)
                    if path.stem != f"v{document['version']}":
                        raise AssertionError(f"misnamed version fixture: {path}")
                    covered.add(document["version"])
                elif path.stem.startswith("invalid-") or path.stem == "newer":
                    if validator.is_valid(document):
                        raise AssertionError(f"schema accepted invalid fixture: {path}")
                else:
                    raise AssertionError(f"unclassified fixture: {path}")
        if covered != supported:
            raise AssertionError(f"fixture versions {covered} != schema versions {supported}")

    def test_schema_rejects_wrong_field_types_and_accepts_defaults(self):
        schema = json.loads((STORE / "schemas" / "graphs.schema.json").read_text())
        validator = Draft7Validator(schema)
        for version, graph in (
            (1, {"id": "g", "name": "Mine"}),
            (2, {"id": "g", "name": "Mine", "nodes": []}),
        ):
            validator.validate({"version": version, "graphs": [graph]})
            for field, value in (
                ("id", 1),
                ("kind", "unknown"),
                ("speaker_labels", "true"),
                ("trigger", {"kind": "unknown"}),
                ("voice", []),
            ):
                with self.subTest(version=version, field=field):
                    if validator.is_valid(
                        {"version": version, "graphs": [{**graph, field: value}]}
                    ):
                        raise AssertionError(f"schema accepted wrong type for {field}")


if __name__ == "__main__":
    unittest.main()
