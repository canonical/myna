"""CI contract for every supported stored-setups version (make test-dev).

Uses a strict stdlib Draft-07 subset, optionally cross-checked with jsonschema.
The schema describes storage shape, not runtime topology or provider validity.
"""

import json
import unittest
from pathlib import Path

from graphs_schema import StdlibDraft7Validator

ROOT = Path(__file__).resolve().parents[1]
STORE = ROOT / "client" / "myna-graphs"


class GraphsSchemaTests(unittest.TestCase):
    def test_versioned_fixtures(self):
        schema = json.loads((STORE / "schemas" / "graphs.schema.json").read_text())
        validator = StdlibDraft7Validator(schema)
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
        validator = StdlibDraft7Validator(schema)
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

    def test_optional_jsonschema_cross_check(self):
        try:
            from jsonschema import Draft7Validator
        except ImportError:
            return  # The required fixture gate above remains fully stdlib.
        schema = json.loads((STORE / "schemas" / "graphs.schema.json").read_text())
        Draft7Validator.check_schema(schema)
        reference = Draft7Validator(schema)
        validator = StdlibDraft7Validator(schema)
        for path in sorted((STORE / "tests" / "fixtures").glob("*.json")):
            with self.subTest(fixture=path.name):
                document = json.loads(path.read_text())
                if validator.is_valid(document) != reference.is_valid(document):
                    raise AssertionError(f"validators disagree on {path}")


class StdlibValidatorTests(unittest.TestCase):
    def test_keyword_semantics(self):
        cases = [
            (True, "anything", True),
            (False, "anything", False),
            ({"type": "integer"}, 1, True),
            ({"type": "integer"}, 1.5, False),
            ({"type": "integer"}, 1.0, True),
            ({"type": "integer"}, True, False),
            ({"const": 1}, True, False),
            ({"enum": [False]}, 0, False),
            ({"const": {"nested": [True]}}, {"nested": [1]}, False),
            ({"const": {"nested": [1]}}, {"nested": [1.0]}, True),
            ({"const": [1]}, [], False),
            ({"type": "boolean"}, 1, False),
            ({"type": "null"}, None, True),
            ({"type": "string"}, [], False),
            ({"oneOf": [{}, {}]}, "overlap", False),
            ({"anyOf": [{}, {}]}, "overlap", True),
            ({"anyOf": [{"type": "null"}, {"type": "string"}]}, None, True),
            ({"anyOf": [{"type": "null"}, {"type": "string"}]}, [], False),
            ({"type": "array", "items": {"type": "string"}}, [1], False),
            ({"type": "array", "items": {"type": "string"}}, [], True),
            ({"required": ["id"]}, {}, False),
            ({"required": ["id"]}, "not an object", True),
            ({"properties": {"id": {"type": "string"}}}, {"id": 1}, False),
            ({"properties": {"id": {"type": "string"}}}, {"other": 1}, True),
            ({"additionalProperties": False}, {"extra": 1}, False),
            (
                {"properties": {"id": {"type": "string"}}, "additionalProperties": False},
                {"id": "g"},
                True,
            ),
            ({"additionalProperties": {"type": "string"}}, {"extra": 1}, False),
            ({"additionalProperties": {"type": "string"}}, {"extra": "x"}, True),
            (
                {
                    "definitions": {"s": {"type": "string"}},
                    "$ref": "#/definitions/s",
                },
                1,
                False,
            ),
        ]
        for schema, document, expected in cases:
            with self.subTest(schema=schema, document=document):
                validator = StdlibDraft7Validator(schema)
                if validator.is_valid(document) != expected:
                    raise AssertionError(f"unexpected validation result: {schema}, {document}")
                if expected:
                    validator.validate(document)
                else:
                    try:
                        validator.validate(document)
                    except ValueError:
                        pass
                    else:
                        raise AssertionError("validate must reject invalid documents")

    def test_schema_errors_fail_loudly_even_in_unused_definitions(self):
        for schema in (
            {"minimum": 1},
            {"definitions": {"unused": {"typo": "string"}}},
            {"$schema": "https://json-schema.org/draft/2020-12/schema"},
            {"$ref": "#/definitions/missing"},
            {"$ref": "https://example.org/schema"},
            {"type": "typo"},
            {"type": ["string", "null"]},
            {"title": 1},
            {"enum": [1, 1.0]},
            {"enum": []},
            {"required": ["id", "id"]},
            {"required": "id"},
            {"oneOf": []},
            {"properties": []},
            {"items": []},
            {"additionalProperties": 1},
        ):
            with self.subTest(schema=schema):
                try:
                    StdlibDraft7Validator(schema)
                except ValueError:
                    pass
                else:
                    raise AssertionError(f"validator accepted unsupported schema: {schema}")


if __name__ == "__main__":
    unittest.main()
