"""Measure one scenario at a time in a fresh lab; output contains no credentials."""

import json
import math
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from http.client import HTTPException

from judge_probe import run_judge
from probe import check, core, delegate, neis, register, slbe, soj, sql

RESOLVE = "/service-account/delegations/resolve"


def counters():
    # count top-level application DML, including authorization and audits. Ignore
    # transaction control, connection tests, periodic job/notification polls and port reports.
    rows = sql(
        "core",
        """
        WITH app AS (
          SELECT r.rolname, s.calls, regexp_replace(s.query, '[[:space:]]+', ' ', 'g') AS q
          FROM pg_stat_statements s JOIN pg_roles r ON r.oid = s.userid
          WHERE s.toplevel AND r.rolname IN ('core','slbe','soj')
        )
        SELECT rolname, sum(calls) FROM app
        WHERE q !~* '^(BEGIN|COMMIT|ROLLBACK|SET |SHOW |SELECT [$]1$|SELECT pg_|SELECT set_config)'
          AND q !~* 'FROM (jobs|event_outbox|judge_notification_outbox) |^WITH candidate AS . SELECT a.id FROM judge_attempts'
          AND q !~* 'service_instance_ports|service_port_leases|^SELECT id FROM judge_attempts WHERE status'
        GROUP BY rolname
    """,
    )
    result = {name: int(count) for name, count in (row.split("|") for row in rows.splitlines())}
    result["neis"] = neis("GET", "/count")["mealServiceDietInfo"]
    return result


def report(name, before, samples, **fields):
    after = counters()
    per_unit = {key: round((after[key] - before.get(key, 0)) / samples, 3) for key in sorted(after)}
    print(json.dumps(dict(scenario=name, samples=samples, calls_per_unit=per_unit, **fields), sort_keys=True))


def load(name, count, operation):
    def once(_):
        start = time.perf_counter()
        try:
            operation()
        except (HTTPException, OSError, ValueError, RuntimeError, KeyError, IndexError):
            return None
        return (time.perf_counter() - start) * 1000

    with ThreadPoolExecutor(max_workers=4) as pool:
        for task in [pool.submit(operation) for _ in range(20)]:
            task.result()
        before = counters()
        times = sorted(t for t in pool.map(once, range(count)) if t is not None)
    errors = count - len(times)
    p95 = round(times[math.ceil(len(times) * 0.95) - 1], 3) if times else None
    report(name, before, count, p95_ms=p95, errors=errors, error_rate=errors / count)
    check(not errors, f"{name} failed under load")


def home(token, samples, scenario="home"):
    with subprocess.Popen(
        ["node", "home.cjs", str(samples)], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as node:
        node.stdin.write(token + "\n")
        node.stdin.flush()
        check(node.stdout.readline().strip() == "READY", "Student home warm-up failed")
        before = counters()
        try:
            output, _ = node.communicate("\n", timeout=120)
        except subprocess.TimeoutExpired:
            node.kill()
            raise
        result = json.loads(output)
        report(
            scenario,
            before,
            samples,
            p95_ms=result["p95Ms"],
            errors=result["errors"],
            error_rate=result["errors"] / samples,
            get_requests=result["gets"],
            http_errors=result["httpErrors"],
        )
        check(
            node.returncode == 0 and not result["errors"] and result["gets"] >= 5 * samples, "Student home failed"
        )


def verify_isolation(state, count):
    scope = "academic.placements.self"
    first, second = [register(state["admin"], code, [scope]) for code in ("practice-a", "practice-b")]
    day = datetime.now(timezone(timedelta(hours=9))).date().isoformat()

    def request(account, user):
        return {
            "token": delegate(state[user], account, scope),
            "scope": scope,
            "requireStudent": True,
            "weekOf": day,
        }

    one = request(first, "student")
    two = request(second, "control")
    core("POST", RESOLVE, first["accessToken"], two, 401)
    core("POST", RESOLVE, second["accessToken"], one, 401)

    def resolve():
        result = core("POST", RESOLVE, first["accessToken"], one)
        check(
            result["userId"] == state["student_id"]
            and result["serviceId"] == first["id"]
            and result["isStudent"]
            and result["classId"]
            and len(result["days"]) == 7,
            "Week mismatch",
        )

    load("delegation_week", count, resolve)
    path = f"/admin/services/{first['id']}/accounts/{first['accountId']}/scopes"
    core("PUT", path, state["admin"], {"expectedRevision": 1, "scopes": []})
    core("POST", RESOLVE, first["accessToken"], one, 403)
    core("POST", RESOLVE, second["accessToken"], two)
    core("POST", "/auth/logout", state["control"], status=204)
    core("POST", RESOLVE, second["accessToken"], two, 401)
    print("PASS service isolation, scope and session revocation")


def check_user_permission(state):
    permission = int(
        sql("core", "SELECT id FROM permissions WHERE code='school.meals.manage' AND service_id IS NULL")
    )
    path = f"/admin/users/{state['control_id']}/permissions/{permission}"
    core("PUT", path, state["admin"], {"effect": "ALLOW"}, 204)
    service = state["slbe"]
    scope = "meals.manage"
    body = {"scope": scope, "token": delegate(state["control"], service, scope)}
    core("POST", RESOLVE, service["accessToken"], body)
    core("DELETE", path, state["admin"], status=204)
    core("POST", RESOLVE, service["accessToken"], body, 403)
    print("PASS immediate user permission revocation")


def meals(state, samples, baseline):
    path = f"/schools/{state['school_id']}/meals?date="
    before = counters()

    def menu():
        result = slbe("GET", path + "2026-04-06")
        check(len(result) == 1 and result[0]["mealType"] == "LUNCH", "Wrong meal")

    menu()
    report("first_lunch", before, 1)
    load("cached_lunch", samples, menu)
    before = counters()

    def empty():
        check(slbe("GET", path + "2026-04-11") == [], "Expected an empty weekend")

    empty()
    # Simulate three minutes passing only in this disposable database, keeping the app clock unchanged.
    sql(
        "slbe",
        """UPDATE meal_fetch_state SET expires_at=expires_at-interval '3 minutes'
                   WHERE meal_date='2026-04-11' AND owner IS NULL""",
    )
    empty()
    calls = counters()["neis"] - before["neis"]
    print(json.dumps({"scenario": "weekend_3min", "requests": 2, "neis": calls}))
    check(calls == 1 or (baseline and calls == 2), "Weekend meal cache miss after three minutes")


def measure(state, mode, samples, baseline, submissions):
    if mode != "core":
        meals(state, samples, baseline)
        user = delegate(state["student"], state["soj"], "oj.self")
        for name, scope, token in [
            ("soj", "oj.self", user),
            ("slbe", "meals.manage", delegate(state["admin"], state["slbe"], "meals.manage")),
        ]:
            service = state[name]
            body = {"token": token, "scope": scope, "requireStudent": (name == "soj")}

            def resolve(service=service, body=body, name=name):
                answer = core("POST", RESOLVE, service["accessToken"], body)
                check(answer["serviceId"] == service["id"], "Delegated to wrong service")
                if name == "soj":
                    check(answer["isStudent"] and answer["userId"] == state["student_id"], "Wrong student")

            load("delegation_" + scope, samples, resolve)

        def recommendations():
            page = soj("GET", "/problems/recommendations?limit=10", user)
            check(page["method"] == "DIFFICULTY_TAGS" and len(page["items"]) == 1, "Unexpected candidate")

        load("recommendations", samples, recommendations)
        manager = delegate(state["admin"], state["soj"], "oj.manage")

        def submit():
            return run_judge(
                core,
                soj,
                manager,
                user,
                state["student"],
                state["control"],
                lambda stmt: sql("soj", stmt),
                mode,
                state["judge_key"],
                state["soj"]["id"],
            )

        verdict = submit()
        print(json.dumps(verdict, sort_keys=True))
        check(not soj("GET", "/problems/recommendations?limit=10", user)["items"], "Solved candidate remained")
    home(state["student"], samples)
    # Keep one notification for the dashboard comparison. Additional submissions
    # run serially afterwards, each with a fresh idempotency key and a retry.
    if mode == "judge" and submissions > 1:
        trials = [verdict] + [submit() for _ in range(submissions - 1)]
        check(len({t["submission_id"] for t in trials}) == submissions, "Unexpected submission count")
        durations = {
            key: sorted(t[key] for t in trials)[math.ceil(submissions * 0.95) - 1]
            for key in ("submit_http_ms", "queue_wait_ms", "grading_ms")
        }
        print(
            json.dumps(
                {
                    "scenario": "real_judge",
                    "samples": submissions,
                    "errors": 0,
                    "p95": durations,
                    "notifications": sum(t["student_notifications"] for t in trials),
                }
            )
        )
        if submissions > 6:
            home(state["student"], samples, "home_paged")
    if mode != "core":
        check_user_permission(state)
    verify_isolation(state, samples)
