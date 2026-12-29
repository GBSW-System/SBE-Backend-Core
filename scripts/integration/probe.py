"""Private fixture controller. Only runs in the isolated Compose project."""

import json
import os
import secrets
import shlex
import subprocess
import sys
from datetime import date, datetime, timedelta, timezone
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import ClassVar
from urllib.parse import parse_qs, urlsplit

from judge_probe import prepare_problem

HOST = "127.0.0.1"
STATE = Path("/state/fixture.json")


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def sql(db, statement):
    # Keep login secrets and SQL text out of process arguments and failure messages.
    env = dict(os.environ, PGPASSWORD=Path("/run/secrets/password").read_text().strip())
    result = subprocess.run(
        ["psql", "-X", "-w", "-Atq", "-v", "ON_ERROR_STOP=1", "-h", "db", "-U", "postgres", "-d", db],
        input=statement,
        env=env,
        text=True,
        capture_output=True,
        check=False,
        timeout=20,
    )
    check(result.returncode == 0, f"Fixture SQL failed in {db}")
    return result.stdout.strip()


def config(app, **settings):
    target = Path("/settings") / app / "env"
    target.write_text("".join(f"{key}={shlex.quote(str(value))}\n" for key, value in settings.items()))
    target.chmod(0o400)
    os.chown(target, 10001, 10001)


def database(mode):
    check(not STATE.exists(), "Use an empty integration project")
    state = {}
    for name in ["core"] + ([] if mode == "core" else ["soj", "slbe"]):
        password = secrets.token_hex(32)
        sql(
            "postgres",
            f"CREATE ROLE {name} LOGIN PASSWORD '{password}'; CREATE DATABASE {name} OWNER {name};"
            f"REVOKE CONNECT ON DATABASE {name} FROM PUBLIC; GRANT CONNECT ON DATABASE {name} TO {name};",
        )
        sql(name, "CREATE EXTENSION pg_stat_statements")
        state[name] = password
    common = {"SBE_GRPC_TLS_ENABLED": "false", "SBE_GATEWAY_TOKEN": secrets.token_urlsafe(36)}
    config(
        "rust",
        **common,
        DATABASE_URL=f"postgresql://core:{state.pop('core')}@db:5432/core",
        GRPC_ADDR="127.0.0.1:50051",
    )
    config(
        "gateway",
        **common,
        SBE_GRPC_HOST=HOST,
        SPRING_DOCKER_COMPOSE_ENABLED="false",
        SBE_AI_CHAT_ENABLED="false",
        SERVER_ADDRESS=HOST,
        SERVER_PORT=8080,
    )
    STATE.write_text(json.dumps(state))


def client(port, prefix):
    def send(method, path, token=None, body=None, status=200, headers=None):
        request = dict(headers or {})
        if token:
            request["Authorization"] = "Bearer " + token
        if body is not None:
            request["Content-Type"] = "application/json"
        conn = HTTPConnection(HOST, port, timeout=15)
        try:
            conn.request(method, prefix + path, None if body is None else json.dumps(body), request)
            with conn.getresponse() as response:
                check(
                    response.status == status, f"{method} {prefix}{path} expected {status}, got {response.status}"
                )
                result = response.read()
                return json.loads(result) if result else None
        finally:
            conn.close()

    return send


core = client(8080, "/api/sbe")
slbe = client(8081, "/api/slbe")
soj = client(8082, "/api/soj")
neis = client(9090, "")


class Fixture(BaseHTTPRequestHandler):
    # NEIS sends the API key as a query parameter. Never log the URL.
    counts: ClassVar[dict[str, int]] = {"schoolInfo": 0, "mealServiceDietInfo": 0}

    def log_message(self, *args):
        pass

    def do_GET(self):
        url = urlsplit(self.path)
        name = url.path.rsplit("/", 1)[-1]
        if name == "count":
            result = self.counts
        elif name in self.counts:
            self.counts[name] += 1
            row = {"ATPT_OFCDC_SC_CODE": "J10", "SD_SCHUL_CODE": "1234567"}
            if name == "schoolInfo":
                row.update(SCHUL_NM="테스트고등학교", LCTN_SC_NM="테스트시")
            else:
                day = parse_qs(url.query)["MLSV_YMD"][0]
                row.update(MLSV_YMD=day, MMEAL_SC_CODE="2", DDISH_NM="밥<br/>국", CAL_INFO="700 Kcal")
            result = {
                name: [{"head": [{"list_total_count": 1}, {"RESULT": {"CODE": "INFO-000"}}]}, {"row": [row]}]
            }
            if name == "mealServiceDietInfo" and day == "20260411":
                result = {"RESULT": {"CODE": "INFO-200", "MESSAGE": "no data"}}
        else:
            self.send_error(404)
            return
        data = json.dumps(result).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def register(admin, code, scopes):
    service = core("POST", "/admin/services", admin, {"code": code, "name": code}, 201)
    sid = service["id"]
    path = f"/admin/services/{sid}"
    core("PUT", path + "/status", admin, {"expectedRevision": service["revision"], "active": True})
    account = core("POST", path + "/accounts", admin, {"name": "integration", "scopes": scopes}, 201)
    return dict(id=sid, **account)


def delegate(token, service, scope):
    return core("POST", "/me/delegations", token, {"serviceId": service["id"], "scope": scope})["token"]


def bootstrap(mode):
    state = json.loads(STATE.read_text())
    version = int(sql("core", "SELECT max(version) FROM _sqlx_migrations WHERE success"))
    check(version >= 26, "Core must have migration 26")
    manager = {"loginId": "fixture-admin", "password": secrets.token_urlsafe(32)}
    core("POST", "/admin/create", body=dict(manager, name="Lab admin"), status=201)
    admin = state["admin"] = core("POST", "/auth/login", body=manager)["accessToken"]
    check(core("GET", "/admin/ops/readiness", admin)["databaseReady"], "Core DB is not ready")
    today = datetime.now(timezone(timedelta(hours=9))).date()
    year = today.year - int(today.month < 3)
    end = date(year + 1, 3, 1) - timedelta(days=1)
    core(
        "POST",
        "/academic/years",
        admin,
        {"year": year, "startDate": f"{year}-03-01", "endDate": end.isoformat()},
        201,
    )
    room = core("POST", f"/academic/years/{year}/classes", admin, {"grade": 1, "number": 1}, 201)["id"]
    for number, who in enumerate(["student", "control"], 1):
        creds = {"loginId": "fixture-" + who, "password": secrets.token_urlsafe(32)}
        uid = core(
            "POST",
            "/academic/users",
            admin,
            {"name": who, "accountType": "STUDENT", "profileNumber": f"lab-{number}"},
            201,
        )["id"]
        invitation = core("POST", f"/admin/users/{uid}/invitations", admin, {"loginId": creds["loginId"]}, 201)
        core(
            "POST",
            "/auth/activate",
            body={"token": invitation["token"], "newPassword": creds["password"]},
            status=204,
        )
        state[who] = core("POST", "/auth/login", body=creds)["accessToken"]
        state[who + "_id"] = uid
        core(
            "PUT",
            f"/academic/students/{uid}/years/{year}/placement",
            admin,
            {"expectedRevision": 0, "effectiveDate": f"{year}-03-01", "classId": room, "studentNumber": number},
        )
    print("Core ready, SQLx", version, "admin plus two enrolled students logged in")
    if mode != "core":
        state["judge_key"] = secrets.token_hex(32)
        config("worker", DMOJ_JUDGE_NAME="soj-local", DMOJ_JUDGE_KEY=state["judge_key"])
        os.chown("/problems", 10001, 10001)
        for name, scopes, extra in [
            (
                "slbe",
                ["meals.manage"],
                {
                    "NEIS_ALLOW_LOOPBACK_HTTP": "true",
                    "NEIS_BASE_URL": "http://127.0.0.1:9090",
                    "NEIS_TOKEN": secrets.token_hex(16),
                },
            ),
            (
                "soj",
                ["oj.self", "oj.manage", "notifications.send"],
                {
                    "SOJ_JUDGE_ENABLED": "true",
                    "SOJ_JUDGE_KEY": state["judge_key"],
                    "SOJ_JUDGE_ID": "soj-local",
                    "SOJ_NOTIFICATIONS_ENABLED": "true",
                    "SOJ_DMOJ_PROBLEM_DIRECTORY": "/problems",
                },
            ),
        ]:
            service = register(admin, name, ["ports.report", *scopes])
            db_password = state.pop(name)
            state[name] = service
            config(
                name,
                SPRING_DATASOURCE_URL=f"jdbc:postgresql://db:5432/{name}",
                SPRING_DATASOURCE_USERNAME=name,
                SPRING_DATASOURCE_PASSWORD=db_password,
                SERVER_ADDRESS=HOST,
                SPRING_DOCKER_COMPOSE_ENABLED="false",
                SBE_API_URL="http://127.0.0.1:8080/api/sbe",
                SBE_ALLOW_LOOPBACK_HTTP="true",
                SBE_SERVICE_ID=service["id"],
                SBE_SERVICE_TOKEN=service["accessToken"],
                **extra,
            )
        base = f"/admin/services/{state['soj']['id']}"
        core("PUT", base + f"/roster-scopes/{room}", admin, {"expectedRevision": 0})
        core(
            "PUT",
            base + "/notification-types/submission.graded",
            admin,
            {"expectedRevision": 0, "label": "Graded", "active": True, "recipients": "SCOPED_STUDENTS"},
        )
    STATE.write_text(json.dumps(state))


def services(baseline):
    state = json.loads(STATE.read_text())
    check(soj("GET", "/health")["status"] == "UP", "SOJ database unavailable")
    version = int(
        sql("soj", "SELECT max(version::int) FROM flyway_schema_history WHERE success AND version IS NOT NULL")
    )
    check(version >= (9 if baseline else 10), "SOJ migration missing. Use V10 or later for the current suite")
    check(sql("slbe", "SELECT to_regclass('meal_fetch_state')") == "meal_fetch_state", "SLBE schema missing")
    manage = delegate(state["admin"], state["slbe"], "meals.manage")
    school = slbe("POST", "/schools", manage, {"name": "테스트고등학교"})
    state["school_id"] = school["id"]
    prepare_problem(soj, delegate(state["admin"], state["soj"], "oj.manage"))
    print("SLBE schema, school registration and SOJ problem published, Flyway", version)
    STATE.write_text(json.dumps(state))


def inspect():
    state = json.loads(STATE.read_text())
    print("Core", core("GET", "/admin/ops/readiness", state["admin"]))
    print("Inbox", core("GET", "/me/notifications/unread-count", state["student"]))
    if "school_id" in state:
        print("SOJ", soj("GET", "/health"))
        print("SLBE", slbe("GET", f"/schools/{state['school_id']}/meals?date=2026-04-06"))


if __name__ == "__main__":
    os.umask(0o077)
    if sys.argv[1] == "neis":
        HTTPServer((HOST, 9090), Fixture).serve_forever()
    elif sys.argv[1] == "database":
        database(sys.argv[2])
    elif sys.argv[1] == "bootstrap":
        bootstrap(sys.argv[2])
    elif sys.argv[1] == "services":
        services(sys.argv[4] == "baseline")
    elif sys.argv[1] == "inspect":
        inspect()
    elif sys.argv[1] == "measure":
        from measure import measure

        measure(
            json.loads(STATE.read_text()),
            sys.argv[2],
            int(sys.argv[3]),
            sys.argv[4] == "baseline",
            int(sys.argv[5]),
        )
