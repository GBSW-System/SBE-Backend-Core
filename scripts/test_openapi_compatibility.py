import copy
import unittest

from openapi_compatibility import Comparison


def fixture():
    return {
        "openapi": "3.1.0",
        "paths": {
            "/items/{id}": {"get": {
                "parameters": [{"in": "path", "name": "id", "required": True,
                                "schema": {"type": "integer"}}],
                "responses": {"200": {"content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/Item"},
                }}}},
            }},
        },
        "components": {"schemas": {"Item": {
            "type": "object",
            "required": ["name"],
            "properties": {"name": {"type": "string"}, "child": {"$ref": "#/components/schemas/Item"}},
        }}},
    }


class CompatibilityTest(unittest.TestCase):
    def setUp(self):
        self.previous = fixture()
        self.candidate = copy.deepcopy(self.previous)
        self.get = self.candidate["paths"]["/items/{id}"]["get"]
        self.schema = self.candidate["components"]["schemas"]["Item"]

    def findings(self):
        return " ".join(Comparison(self.previous, self.candidate).compare())

    def test_extra_optional_inputs_and_fields_are_compatible(self):
        self.get["parameters"].append({"name": "sort", "in": "query", "schema": {"type": "string"}})
        self.schema["properties"]["description"] = {"type": "string"}
        self.candidate["servers"] = [{"url": "https://example.test"}]
        self.assertFalse(self.findings())

    def test_route_removal_is_detected(self):
        del self.candidate["paths"]["/items/{id}"]
        self.assertIn("route removed", self.findings())

    def test_required_input_and_recursive_response_model_changes_are_detected(self):
        self.get["parameters"].append({"name": "format", "in": "query", "required": True})
        self.schema["properties"]["name"]["type"] = "integer"
        report = self.findings()
        self.assertIn("required input parameter added", report)
        self.assertIn("name: type constraint changed", report)

    def test_authentication_changes_are_detected(self):
        self.get["security"] = [{"bearerAuth": []}]
        self.assertIn("accepted authentication option", self.findings())

    def test_response_media_type_and_status_are_compared(self):
        self.get["responses"]["200"]["content"] = {"text/plain": {}}
        self.assertIn("media type removed", self.findings())
        self.get["responses"] = {}
        self.assertIn("response status removed", self.findings())

    def test_response_guarantee_removal(self):
        self.schema["required"] = []
        self.assertIn("response property is no longer guaranteed", self.findings())


if __name__ == "__main__":
    unittest.main()
