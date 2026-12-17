"""Strict stdlib validator for the Draft-07 subset used by stored setups.

Unsupported keywords and malformed schemas fail at construction, including in
unused definitions. This is deliberately not a general JSON Schema library.
"""

DRAFT_07 = "http://json-schema.org/draft-07/schema#"
TYPES = {
    "object": lambda value: isinstance(value, dict),
    "array": lambda value: isinstance(value, list),
    "string": lambda value: isinstance(value, str),
    "boolean": lambda value: isinstance(value, bool),
    "null": lambda value: value is None,
    "integer": lambda value: (
        not isinstance(value, bool)
        and (isinstance(value, int) or (isinstance(value, float) and value.is_integer()))
    ),
}
KEYWORDS = {
    "$schema",
    "title",
    "description",
    "definitions",
    "$ref",
    "oneOf",
    "anyOf",
    "type",
    "const",
    "enum",
    "properties",
    "additionalProperties",
    "required",
    "items",
}


def _equal(left, right):
    """JSON equality, where booleans are distinct from numbers."""
    if isinstance(left, bool) or isinstance(right, bool):
        return type(left) is type(right) and left == right
    if isinstance(left, list) and isinstance(right, list):
        return len(left) == len(right) and all(
            _equal(a, b) for a, b in zip(left, right, strict=True)
        )
    if isinstance(left, dict) and isinstance(right, dict):
        return left.keys() == right.keys() and all(
            _equal(value, right[key]) for key, value in left.items()
        )
    return left == right


class StdlibDraft7Validator:
    """Validate storage shape without third-party host dependencies."""

    def __init__(self, schema):
        self.schema = schema
        self._check_schema(schema)

    def _reference(self, reference):
        prefix = "#/definitions/"
        if not isinstance(reference, str) or not reference.startswith(prefix):
            raise ValueError(f"unsupported schema reference: {reference!r}")
        name = reference[len(prefix) :].replace("~1", "/").replace("~0", "~")
        definitions = self.schema.get("definitions", {})
        if not isinstance(definitions, dict) or name not in definitions:
            raise ValueError(f"missing schema reference: {reference}")
        return definitions[name]

    def _check_schema(self, schema):
        if isinstance(schema, bool):
            return
        if not isinstance(schema, dict) or schema.keys() - KEYWORDS:
            raise ValueError(f"unsupported schema: {schema!r}")
        for keyword in ("$schema", "title", "description"):
            if keyword in schema and not isinstance(schema[keyword], str):
                raise ValueError(f"{keyword} must be a string")
        if "$schema" in schema and schema["$schema"] != DRAFT_07:
            raise ValueError("only Draft-07 is supported")
        if "type" in schema and (
            not isinstance(schema["type"], str) or schema["type"] not in TYPES
        ):
            raise ValueError("unsupported schema type")
        if "$ref" in schema:
            self._reference(schema["$ref"])
        self._check_children(schema)

    def _check_children(self, schema):
        for keyword in ("definitions", "properties"):
            if keyword in schema:
                if not isinstance(schema[keyword], dict):
                    raise ValueError(f"{keyword} must be an object")
                for child in schema[keyword].values():
                    self._check_schema(child)
        for keyword in ("oneOf", "anyOf", "enum", "required"):
            if keyword not in schema:
                continue
            values = schema[keyword]
            if not isinstance(values, list) or (keyword != "required" and not values):
                raise ValueError(f"{keyword} must be an array (nonempty except required)")
            if keyword == "required" and (
                any(not isinstance(value, str) for value in values)
                or len(set(values)) != len(values)
            ):
                raise ValueError("required must contain unique strings")
            if keyword == "enum" and any(
                _equal(value, other)
                for index, value in enumerate(values)
                for other in values[:index]
            ):
                raise ValueError("enum must contain unique values")
            if keyword in ("oneOf", "anyOf"):
                for child in values:
                    self._check_schema(child)
        for keyword in ("items", "additionalProperties"):
            if keyword in schema:
                self._check_schema(schema[keyword])

    def _matches(self, schema, document):
        if isinstance(schema, bool):
            return schema
        # Draft-07 ignores siblings of $ref during instance validation.
        if "$ref" in schema:
            return self._matches(self._reference(schema["$ref"]), document)
        if "type" in schema and not TYPES[schema["type"]](document):
            return False
        if "const" in schema and not _equal(document, schema["const"]):
            return False
        if "enum" in schema and not any(_equal(document, v) for v in schema["enum"]):
            return False
        if (
            "oneOf" in schema
            and sum(self._matches(child, document) for child in schema["oneOf"]) != 1
        ):
            return False
        if "anyOf" in schema and not any(
            self._matches(child, document) for child in schema["anyOf"]
        ):
            return False
        if isinstance(document, list):
            return all(self._matches(schema.get("items", True), v) for v in document)
        if isinstance(document, dict):
            return self._matches_object(schema, document)
        return True

    def _matches_object(self, schema, document):
        if any(key not in document for key in schema.get("required", [])):
            return False
        properties = schema.get("properties", {})
        return all(
            self._matches(properties.get(key, schema.get("additionalProperties", True)), value)
            for key, value in document.items()
        )

    def is_valid(self, document):
        return self._matches(self.schema, document)

    def validate(self, document):
        if not self.is_valid(document):
            raise ValueError(f"document does not match schema: {document!r}")
