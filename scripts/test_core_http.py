#!/usr/bin/env python3
"""Test the built Java gateway and Rust core against a new disposable local database.

Build with ./gradlew bootJar and cargo build --locked in backend-rust. Set
SBE_HTTP_TEST_DATABASE_URL to a loopback PostgreSQL *_test maintenance database
with CREATEDB access. Requires psql and JDK 25. No application .env is loaded.
"""

import http.client
import json
import os
import re
import secrets
import socket
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import quote, unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
HOST = "127.0.0.1"


def check(condition, message):
    if not condition:
        raise AssertionError(message)


@contextmanager
def database(scratch):
    source = urlsplit(os.environ.get("SBE_HTTP_TEST_DATABASE_URL", ""))
    if (source.scheme not in ("postgres", "postgresql") or source.hostname != HOST
            or not source.port or not source.username or source.query or source.fragment
            or not re.fullmatch(r"/[a-z0-9_]+_test", source.path)):
        raise ValueError("Set SBE_HTTP_TEST_DATABASE_URL to postgres://user@127.0.0.1:port/name_test")
    user, password = unquote(source.username), unquote(source.password or "")
    env = {"PATH": os.environ["PATH"], "HOME": scratch, "PGHOST": HOST, "PGPORT": str(source.port),
           "PGUSER": user, "PGPASSWORD": password, "PGCONNECT_TIMEOUT": "5"}
    name = "sbe_http_" + secrets.token_hex(8) + "_test"
    maintenance = source.path[1:]

    def sql(statement, target=name):
        return subprocess.check_output(
            ["psql", "-X", "-w", "-Atq", "-v", "ON_ERROR_STOP=1", "-d", target],
            input=statement, env=env, text=True, timeout=20).strip()

    sql(f"CREATE DATABASE {name}", maintenance)
    try:
        credentials = quote(user, safe="") + (":" + quote(password, safe="") if password else "")
        yield f"postgresql://{credentials}@{HOST}:{source.port}/{name}", sql
    finally:
        sql(f"DROP DATABASE {name}", maintenance)


@contextmanager
def server(scratch, command, settings, name):
    # A fresh port per process allows multiple jobs to run on the same host.
    with socket.socket() as reserve:
        reserve.bind((HOST, 0))
        port = reserve.getsockname()[1]
    if name == "rust":
        settings = dict(settings, GRPC_ADDR=f"{HOST}:{port}")
    else:
        settings = dict(settings, SERVER_ADDRESS=HOST, SERVER_PORT=str(port))
    with (Path(scratch) / f"{name}.log").open("wb") as log, subprocess.Popen(
            command, cwd=scratch, env=settings, stdout=log, stderr=subprocess.STDOUT) as process:
        try:
            deadline = time.monotonic() + 60
            while process.poll() is None and time.monotonic() < deadline:
                try:
                    with socket.create_connection((HOST, port), timeout=0.3):
                        break
                except OSError:
                    time.sleep(0.2)
            else:
                raise RuntimeError(f"{name} did not start. Check the build, JDK and PostgreSQL version.")
            yield port
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def client(port):
    def send(method, path, token=None, body=None, status=200):
        headers = {"Authorization": "Bearer " + token} if token else {}
        if body is not None:
            headers["Content-Type"] = "application/json"
        connection = http.client.HTTPConnection(HOST, port, timeout=15)
        try:
            connection.request(method, "/api/sbe" + path, None if body is None else json.dumps(body), headers)
            with connection.getresponse() as response:
                check(response.status == status, f"{method} {path}: expected {status}, got {response.status}")
                raw = response.read()
                if path == "/auth/login" and status == 200:
                    check("no-store" in response.getheader("Cache-Control", ""), "Login response was cacheable")
                return json.loads(raw) if raw else None
        finally:
            connection.close()

    return send


def sessions(send, sql):
    manager = {"loginId": "fixture-admin", "password": secrets.token_urlsafe(32)}
    send("POST", "/admin/create", body=dict(manager, name="Test admin"), status=201)
    admin = send("POST", "/auth/login", body=manager)["accessToken"]
    student_id = send("POST", "/academic/users", admin, {
        "name": "Existing student", "accountType": "STUDENT", "profileNumber": "fixture-1"}, 201)["id"]
    credentials = {"loginId": "fixture-student", "password": secrets.token_urlsafe(32)}
    invite = send("POST", f"/admin/users/{student_id}/invitations", admin, {"loginId": credentials["loginId"]}, 201)
    send("POST", "/auth/activate", body={"token": invite["token"], "newPassword": credentials["password"]}, status=204)
    first = send("POST", "/auth/login", body=credentials)["accessToken"]
    other = send("POST", "/auth/login", body=credentials)["accessToken"]
    active = send("GET", "/me/sessions", first)["items"]
    check(len(active) == 2 and sum(s["current"] for s in active) == 1, "Expected two distinct student sessions")
    revoke = "/me/sessions/" + str(next(s["id"] for s in active if not s["current"]))

    # Inject a failure at the last write, after session creation or revocation.
    # This trigger exists solely in the temporary database created by this test.
    sql("""
        CREATE FUNCTION reject_test_audit() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'simulated audit write failure'; END $$;
        CREATE TRIGGER reject_test_audit BEFORE INSERT ON audit_logs FOR EACH ROW
        WHEN (NEW.action IN ('auth.login','auth.logout','session.revoked'))
        EXECUTE FUNCTION reject_test_audit();
    """)
    login_time = "SELECT last_login_at FROM user_credentials WHERE login_id='fixture-student'"
    before = sql(login_time)
    send("POST", "/auth/login", body=credentials, status=502)
    check(sql(login_time) == before, "Failed login changed the last login timestamp")
    send("DELETE", revoke, first, status=502)
    send("POST", "/auth/logout", first, status=502)
    check(send("GET", "/me/sessions", first)["items"] == active, "Failed session mutations did not roll back")
    check(send("GET", "/me", other)["id"] == student_id, "Second session did not survive audit failure")
    sql("DROP TRIGGER reject_test_audit ON audit_logs; DROP FUNCTION reject_test_audit()")

    send("DELETE", revoke, first, status=204)
    send("GET", "/me", other, status=401)
    check(len(send("GET", "/me/sessions", first)["items"]) == 1, "Wrong session count after revocation")
    send("POST", "/auth/logout", first, status=204)
    send("GET", "/me", first, status=401)
    return admin, student_id, send("POST", "/auth/login", body=credentials)["accessToken"]


def intake(send, sql, admin, student_id, student):
    year, date = 2024, "2024-03-04"
    send("POST", "/academic/years", admin, {
        "year": year, "startDate": "2024-03-01", "endDate": "2025-02-28"}, 201)
    room = send("POST", f"/academic/years/{year}/classes", admin, {"grade": 1, "number": 1}, 201)["id"]
    path = f"/academic/classes/{room}"
    common = {"classId": room, "expectedRevision": 0, "effectiveDate": date}
    batch = {"kind": "INTAKE", "year": year, "entries": [
        dict(common, name="New student", profileNumber="fixture-2", studentNumber=2),
        dict(common, studentId=student_id, studentNumber=1),
    ]}
    preview = "/academic/batches/preview"
    roster = path + "/roster?date=" + date
    state = """
        SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM student_profiles),
               (SELECT count(*) FROM user_history), (SELECT count(*) FROM enrollments),
               (SELECT count(*) FROM enrollment_placement_history),
               (SELECT count(*) FROM event_outbox WHERE event_type='academic.student.class_changed'),
               (SELECT count(*) FROM academic_batch_previews WHERE result IS NOT NULL)
    """
    initial = sql(state)
    send("POST", preview, student, batch, 403)
    stale = send("POST", preview, admin, batch)
    check(stale["count"] == 2 and sql(state) == initial, "Preview persisted student or placement data")

    # Updating the catalog invalidates the preview fingerprint after both writes.
    revision = send("GET", path, admin)["revision"]
    send("PATCH", path, admin, {"expectedRevision": revision, "name": "Renamed classroom"})
    failure = send("POST", f"/academic/batches/{stale['batchId']}/apply", admin, status=409)
    check(failure["code"] == "REVISION_CONFLICT", "Stale batch returned the wrong conflict")
    check(sql(state) == initial and not send("GET", roster, admin)["items"], "Stale batch leaked partial changes")
    send("GET", "/me/placement?date=" + date, student, status=404)

    batch_id = send("POST", preview, admin, batch)["batchId"]
    apply = f"/academic/batches/{batch_id}/apply"
    result = send("POST", apply, admin)
    saved = list(map(int, sql(state).split("|")))
    delta = [after - before for after, before in zip(saved, map(int, initial.split("|")))]
    check(delta == [1, 1, 1, 2, 2, 2, 1], f"Unexpected row changes for two placements: {delta}")
    check(result["batchId"] == batch_id and len(result["items"]) == 2, "Incomplete batch response")
    new, existing = result["items"]
    check(existing["studentId"] == student_id, "Batch results do not follow request order")
    rows = send("GET", roster, admin)["items"]
    check(len(rows) == 2 and {r["studentId"]: r["studentNumber"] for r in rows}
          == {new["studentId"]: 2, student_id: 1}, "Roster contains unexpected students")
    placement = send("GET", "/me/placement?date=" + date, student)
    check(placement["enrollmentId"] == existing["enrollmentId"] and placement["classId"] == room,
          "Student cannot read the committed placement")
    check(send("POST", apply, admin) == result and list(map(int, sql(state).split("|"))) == saved,
          "Replaying an applied batch produced duplicate changes")


def delegation_checks(send, admin, student, student_id):
    """Replay the same approved operation with distinct service accounts."""
    scope = "academic.placements.self"
    resolve = "/service-account/delegations/resolve"
    services = []
    for code in ("practice-a", "practice-b"):
        service = send("POST", "/admin/services", admin, {"code": code, "name": code}, 201)
        path = f"/admin/services/{service['id']}"
        send("PUT", path + "/status", admin, {"expectedRevision": service["revision"], "active": True})
        account = send("POST", path + "/accounts", admin, {"name": "reader", "scopes": [scope]}, 201)
        body = {"serviceId": service["id"], "scope": scope}
        student_token = send("POST", "/me/delegations", student, body)["token"]
        auth = account["accessToken"]
        request = {"token": student_token, "scope": scope, "weekOf": "2024-03-04"}
        generic = send("POST", resolve, auth, request)
        check("isStudent" not in generic, "Default delegation disclosed account type")
        approved = send("POST", resolve, auth, dict(request, requireStudent=True))
        check(approved["isStudent"] and approved["userId"] == student_id
              and approved["serviceId"] == service["id"] and len(approved["days"]) == 7,
              "Student verification failed for an approved service")
        admin_token = send("POST", "/me/delegations", admin, body)["token"]
        send("POST", resolve, auth, dict(request, token=admin_token, requireStudent=True), 403)
        services.append((path + f"/accounts/{account['accountId']}/scopes", auth, request, approved["days"]))

    (path, first, one, week), (_, second, two, other_week) = services
    check(week == other_week and week[0].get("classId"), "Delegated academic weeks disagree")
    send("POST", resolve, first, two, 401)
    send("POST", resolve, second, one, 401)
    send("PUT", path, admin, {"expectedRevision": 1, "scopes": []})
    send("POST", resolve, first, one, 403)
    check(send("POST", resolve, second, two)["days"] == week, "Revocation affected a different service")


def main():
    binary = ROOT / "backend-rust/target/debug/sbe-backend"
    jars = [p for p in (ROOT / "build/libs").glob("SBackEnd-*.jar") if not p.name.endswith("-plain.jar")]
    check(binary.is_file() and len(jars) == 1, "Build Rust and Java before running the HTTP test")
    java = str(Path(os.environ["JAVA_HOME"]) / "bin/java") if os.environ.get("JAVA_HOME") else "java"
    with tempfile.TemporaryDirectory() as scratch, database(scratch) as (url, sql):
        Path(scratch, ".env").touch()  # Stop dotenvy from looking in parent directories.
        env = {"PATH": os.environ["PATH"], "LANG": "C.UTF-8", "SBE_GRPC_TLS_ENABLED": "false",
               "SBE_GATEWAY_TOKEN": secrets.token_urlsafe(32)}
        with server(scratch, [binary], dict(env, DATABASE_URL=url), "rust") as grpc:
            gateway = dict(env, SBE_GRPC_HOST=HOST, SBE_GRPC_PORT=str(grpc),
                           SPRING_DOCKER_COMPOSE_ENABLED="false", SBE_AI_CHAT_ENABLED="false")
            with server(scratch, [java, "-jar", jars[0]], gateway, "java") as port:
                send = client(port)
                admin, student_id, student = sessions(send, sql)
                intake(send, sql, admin, student_id, student)
                delegation_checks(send, admin, student, student_id)
                send("DELETE", f"/admin/users/{student_id}/sessions", admin, status=204)
                send("GET", "/me", student, status=401)
    print("Core HTTP passed: login, session revocation, audit rollback, intake rollback, replay and service isolation.")


if __name__ == "__main__":
    main()
