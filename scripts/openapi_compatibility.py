#!/usr/bin/env python3
"""Compare the REST contracts in two snapshot directories without network access."""

import argparse
import json
import sys
from pathlib import Path

METHODS = {"get", "post", "put", "patch", "delete", "head", "options", "trace"}
SCHEMA_CONSTRAINTS = (
    "type", "format", "nullable", "const", "pattern", "minimum", "maximum",
    "exclusiveMinimum", "exclusiveMaximum", "minLength", "maxLength",
    "minItems", "maxItems", "uniqueItems", "minProperties", "maxProperties",
    "readOnly", "writeOnly", "additionalProperties", "oneOf", "anyOf", "allOf", "not",
    "prefixItems", "contains", "dependentRequired", "patternProperties",
)


def canonical(value):
    return json.dumps(value, ensure_ascii=True, sort_keys=True, separators=(",", ":"))


def resolve_local(document, value):
    """Follow only fragment references into this document. Cycles stay as references."""
    seen = set()
    while isinstance(value, dict) and isinstance(ref := value.get("$ref"), str):
        if ref in seen or not ref.startswith("#/"):
            break
        seen.add(ref)
        target = document
        try:
            for part in ref[2:].split("/"):
                part = part.replace("~1", "/").replace("~0", "~")
                target = target[int(part)] if isinstance(target, list) else target[part]
        except (IndexError, KeyError, TypeError, ValueError):
            break
        value = target
    return value


class Comparison:
    def __init__(self, old, new):
        self.old = old
        self.new = new
        self.findings = set()

    def flag(self, context, message):
        self.findings.add(f"{context}: {message}")

    def schema(self, old, new, context, direction, visited=None):
        old = resolve_local(self.old, old)
        new = resolve_local(self.new, new)
        if not isinstance(old, dict) or not isinstance(new, dict):
            if old != new:
                self.flag(context, "schema changed")
            return
        if visited is None:
            visited = set()
        pair = (id(old), id(new))
        if pair in visited:
            return
        visited.add(pair)
        try:
            self.compare_schema(old, new, context, direction, visited)
        finally:
            visited.remove(pair)

    def compare_schema(self, old, new, context, direction, visited):
        previous_ref, new_ref = old.get("$ref"), new.get("$ref")
        if previous_ref != new_ref:
            self.flag(context, "schema reference changed")

        for key in SCHEMA_CONSTRAINTS:
            before, after = old.get(key), new.get(key)
            if before == after and key not in ("additionalProperties", "oneOf", "anyOf", "allOf", "not",
                                             "prefixItems", "contains", "patternProperties"):
                continue
            if key in ("oneOf", "anyOf", "allOf", "prefixItems") and isinstance(before, list) and isinstance(after, list):
                if len(before) != len(after):
                    self.flag(context, f"{key} alternatives changed")
                for index, (a, b) in enumerate(zip(before, after)):
                    self.schema(a, b, f"{context}.{key}[{index}]", direction, visited)
            elif key in ("additionalProperties", "not", "contains") and isinstance(before, dict) and isinstance(after, dict):
                self.schema(before, after, f"{context}.{key}", direction, visited)
            elif key == "patternProperties" and isinstance(before, dict) and isinstance(after, dict):
                if before.keys() != after.keys():
                    self.flag(context, "patternProperties changed")
                for pattern in before.keys() & after.keys():
                    self.schema(before[pattern], after[pattern], f"{context}.patternProperties[{pattern}]", direction, visited)
            elif before != after:
                self.flag(context, f"{key} constraint changed")

        a = {canonical(entry) for entry in old.get("enum", [])}
        b = {canonical(entry) for entry in new.get("enum", [])}
        if direction == "input" and b and (not a or a - b):
            self.flag(context, "input enum accepts fewer values")
        if direction == "output" and a and (not b or b - a):
            self.flag(context, "output enum can return new values")

        a_required, b_required = set(old.get("required", [])), set(new.get("required", []))
        if direction == "input":
            for name in b_required - a_required:
                self.flag(context, f"required input property added: {name}")
        else:
            for name in a_required - b_required:
                self.flag(context, f"required response property is no longer guaranteed: {name}")

        a_properties, b_properties = old.get("properties", {}), new.get("properties", {})
        for name in a_properties.keys() - b_properties.keys():
            self.flag(context, f"property removed: {name}")
        if direction == "output" and old.get("additionalProperties") is False:
            for name in b_properties.keys() - a_properties.keys():
                self.flag(context, f"property added to a previously closed response: {name}")
        for name in a_properties.keys() & b_properties.keys():
            self.schema(a_properties[name], b_properties[name], f"{context}.{name}", direction, visited)
        if "items" in old or "items" in new:
            self.schema(old.get("items"), new.get("items"), context + "[]", direction, visited)

    def parameters(self, document, path_item, operation):
        result = {}
        for value in path_item.get("parameters", []) + operation.get("parameters", []):
            parameter = resolve_local(document, value)
            name = parameter.get("name")
            location = parameter.get("in")
            key = (location, name.lower() if location == "header" and isinstance(name, str) else name)
            if isinstance(name, str) and isinstance(location, str):
                result[key] = parameter
            elif isinstance(ref := parameter.get("$ref"), str):
                result[("ref", ref)] = parameter
        return result

    def content(self, old, new, context, direction):
        for media, before in old.items():
            if media not in new:
                self.flag(context, f"media type removed: {media}")
                continue
            self.schema(before.get("schema"), new[media].get("schema"), f"{context} ({media})", direction)

    def operation(self, a_path, b_path, a, b, context):
        old_params = self.parameters(self.old, a_path, a)
        new_params = self.parameters(self.new, b_path, b)
        for key, old in old_params.items():
            item = f"{context} parameter {key[0]} {key[1]}"
            if key not in new_params:
                self.flag(item, "parameter removed")
                continue
            new = new_params[key]
            if not old.get("required") and new.get("required"):
                self.flag(item, "parameter became required")
            for field in ("style", "explode", "allowReserved"):
                if old.get(field) != new.get(field):
                    self.flag(item, f"{field} changed")
            self.schema(old.get("schema"), new.get("schema"), item, "input")
            self.content(old.get("content", {}), new.get("content", {}), item, "input")
        for key, param in new_params.items():
            if key not in old_params and (param.get("required") or key[0] == "ref"):
                self.flag(context, f"required input parameter added: {key[0]} {key[1]}")

        old_body = resolve_local(self.old, a.get("requestBody", {}))
        new_body = resolve_local(self.new, b.get("requestBody", {}))
        if not old_body.get("required") and new_body.get("required"):
            self.flag(context, "request body became required")
        self.content(old_body.get("content", {}), new_body.get("content", {}), context + " request", "input")
        self.compare_ref(old_body, new_body, context + " request")

        old_responses, new_responses = a.get("responses", {}), b.get("responses", {})
        for status, response in old_responses.items():
            rc = f"{context} response {status}"
            if status not in new_responses:
                self.flag(rc, "response status removed")
                continue
            old_response = resolve_local(self.old, response)
            new_response = resolve_local(self.new, new_responses[status])
            self.content(old_response.get("content", {}), new_response.get("content", {}), rc, "output")
            self.compare_ref(old_response, new_response, rc)
            old_headers = {name.lower(): resolve_local(self.old, value) for name, value in old_response.get("headers", {}).items()}
            new_headers = {name.lower(): resolve_local(self.new, value) for name, value in new_response.get("headers", {}).items()}
            for header, before in old_headers.items():
                if header not in new_headers:
                    self.flag(rc, f"response header removed: {header}")
                    continue
                self.schema(before.get("schema"), new_headers[header].get("schema"), f"{rc} header {header}", "output")

        def security(document, op):
            return {
                canonical({scheme: sorted(scopes) for scheme, scopes in alternative.items()})
                for alternative in op.get("security", document.get("security", [])) or [{}]
            }

        if security(self.old, a) - security(self.new, b):
            self.flag(context, "an accepted authentication option was removed or changed")
        old_schemes = self.old.get("components", {}).get("securitySchemes", {})
        new_schemes = self.new.get("components", {}).get("securitySchemes", {})
        checked = {name for option in a.get("security", self.old.get("security", [])) for name in option}
        for name in checked:
            def scheme(doc, schemes):
                return {k: v for k, v in resolve_local(doc, schemes.get(name, {})).items() if k != "description"}
            if scheme(self.old, old_schemes) != scheme(self.new, new_schemes):
                self.flag(context, f"authentication scheme changed: {name}")

    def compare_ref(self, old, new, context):
        if old.get("$ref") != new.get("$ref"):
            self.flag(context, "external or unresolved reference changed")

    def compare(self):
        previous = self.old["paths"]
        candidate = self.new["paths"]
        for path, path_item in previous.items():
            if not path.startswith("/"):
                continue
            old = resolve_local(self.old, path_item)
            new = resolve_local(self.new, candidate.get(path, {}))
            if path not in candidate:
                for method in METHODS & old.keys():
                    self.flag(f"{method.upper()} {path}", "route removed")
                continue
            self.compare_ref(old, new, path)
            for method in METHODS & old.keys():
                context = f"{method.upper()} {path}"
                if method not in new:
                    self.flag(context, "operation removed")
                else:
                    self.operation(old, new, old[method], new[method], context)
        return sorted(self.findings)


def snapshots(directory):
    if not directory.exists():
        return {}
    result = {}
    files = sorted(directory.glob("*.json"))
    if not files:
        raise ValueError(f"{directory} has no OpenAPI JSON snapshots")
    for filename in files:
        if filename.is_symlink() or filename.stat().st_size > 2 * 1024 * 1024:
            raise ValueError(f"{filename} must be a local OpenAPI JSON file under 2 MiB")
        with filename.open(encoding="utf-8") as source:
            document = json.load(source)
        if not isinstance(document, dict) or not str(document.get("openapi", "")).startswith("3.") or not isinstance(document.get("paths"), dict):
            raise ValueError(f"{filename} is not an OpenAPI 3 snapshot")
        result[filename.name] = document
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    try:
        before, after = snapshots(args.baseline), snapshots(args.candidate)
        if not after:
            raise ValueError("Candidate has no OpenAPI snapshots. Export the documented contracts first.")
        findings = []
        for name, document in before.items():
            if name in after:
                findings.extend(f"{name} {finding}" for finding in Comparison(document, after[name]).compare())
            else:
                findings.append(f"{name}: snapshot removed")
    except (AttributeError, KeyError, OSError, RecursionError, TypeError, ValueError) as exc:
        print(f"OpenAPI check failed: {exc}", file=sys.stderr)
        return 2
    if findings:
        for finding in sorted(findings):
            # JSON escaping keeps repository-controlled strings on one text line in CI logs.
            print(json.dumps(finding, ensure_ascii=True), file=sys.stderr)
        return 1
    print(f"No incompatible changes detected across {len(before)} baseline snapshot(s). "
          f"{len(after) - len(before)} new snapshot(s) added.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
