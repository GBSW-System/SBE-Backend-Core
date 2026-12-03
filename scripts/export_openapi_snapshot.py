#!/usr/bin/env python3
"""Turn a downloaded Swagger JSON file into a stable CI snapshot."""

import argparse
import http.client
import json
import os
import secrets
import socket
import subprocess
import tempfile
import time
from pathlib import Path


MAX_BYTES = 2 * 1024 * 1024


def core_document(jar):
    """Read the core contract from an isolated Java gateway on loopback."""
    java_home = os.environ.get("JAVA_HOME")
    java = str(Path(java_home) / "bin" / "java") if java_home else "java"
    with socket.socket() as reserve:
        reserve.bind(("127.0.0.1", 0))
        port = reserve.getsockname()[1]
    env = {
        "PATH": os.environ.get("PATH", os.defpath),
        "LANG": "C.UTF-8",
        "SERVER_ADDRESS": "127.0.0.1",
        "SERVER_PORT": str(port),
        "SPRING_DOCKER_COMPOSE_ENABLED": "false",
        "SBE_AI_CHAT_ENABLED": "false",
        "SBE_GATEWAY_TOKEN": secrets.token_urlsafe(32),
        "SBE_GRPC_TLS_ENABLED": "false",
        "SBE_GRPC_PORT": "65432",
    }
    with tempfile.TemporaryDirectory() as scratch, tempfile.TemporaryFile() as log:
        with subprocess.Popen([java, "-jar", str(jar.resolve(strict=True))], cwd=scratch,
                              env=env, stdout=log, stderr=subprocess.STDOUT) as process:
            try:
                deadline = time.monotonic() + 60
                while process.poll() is None and time.monotonic() < deadline:
                    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
                    try:
                        connection.request("GET", "/api/sbe/v3/api-docs")
                        with connection.getresponse() as response:
                            if response.status != 200:
                                raise ValueError(f"Core OpenAPI endpoint returned HTTP {response.status}.")
                            return response.read(MAX_BYTES + 1)
                    except (ConnectionRefusedError, ConnectionResetError):
                        time.sleep(0.2)
                    finally:
                        connection.close()
                raise ValueError("The isolated core did not start within 60 seconds.")
            finally:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--boot-jar", action="store_true", help="read from an isolated SBE BootJar")
    parser.add_argument("input", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        if args.boot_jar:
            raw = core_document(args.input)
        else:
            with args.input.open("rb") as file:
                raw = file.read(MAX_BYTES + 1)
    except (OSError, ValueError, http.client.HTTPException) as error:
        parser.error(str(error))
    if len(raw) > MAX_BYTES:
        parser.error("The OpenAPI document exceeds 2 MiB.")
    doc = json.loads(raw)
    if not isinstance(doc, dict) or not str(doc.get("openapi", "")).startswith("3.") or not isinstance(doc.get("paths"), dict):
        parser.error("An OpenAPI 3 JSON document with paths is required.")
    if isinstance(doc.get("servers"), list):
        servers = [
            item for item in doc["servers"]
            if not (isinstance(item, dict) and item.keys() == {"url", "description"}
                    and item["description"] == "Generated server url" and isinstance(item["url"], str))
        ]
        if servers:
            doc["servers"] = servers
        else:
            doc.pop("servers")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(doc, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
