"""End-to-end SOJ probe for the disposable Compose network. No submission runs here."""

import base64
import json
import socket
import struct
import time
import uuid
import zlib
from contextlib import contextmanager, nullcontext

CODE = "integration-sum"
SOURCE = "print(sum(map(int, input().split())))\n"
CASES = [("7 5\n", "12\n"), ("-3 1\n", "-2\n")]


def _check(ok, message):
    if not ok:
        raise AssertionError(message)


def _wait(predicate, seconds, message):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.25)
    raise TimeoutError(message)


def prepare_problem(soj, admin_delegation):
    """Can run before launching DMOJ to include the new package in its first inventory."""

    def encode(value):
        return base64.b64encode(value.encode()).decode()

    existing = next((p for p in soj("GET", "/problems")["items"] if p["code"] == CODE), None)
    if existing:
        return existing["id"]
    revision = {
        "title": "Sum",
        "statement": "Add two integers.",
        "inputDescription": "Two integers",
        "outputDescription": "Their sum",
        "timeLimitMs": 2000,
        "memoryLimitKib": 131072,
        "languages": ["PY3"],
        "difficulty": 1,
        "tags": ["math"],
        "testCases": [{"inputBase64": encode(i), "outputBase64": encode(o)} for i, o in CASES],
    }
    draft = soj("POST", "/admin/problems", admin_delegation, {"code": CODE, "revision": revision}, 201)
    pid = draft["id"]
    soj(
        "PUT",
        f"/admin/problems/{pid}/publish",
        admin_delegation,
        {"revision": 1, "expectedPublishedRevision": None},
    )
    public = soj("GET", f"/problems/{pid}")
    _check(public["revision"] == 1 and public["code"] == CODE, "Problem publication failed")
    return pid


@contextmanager
def _mock_worker(problem, key):
    """DMOJ v5 framing. Acknowledge only our fixed fixture and simulate case results."""
    with socket.create_connection(("127.0.0.1", 9999), timeout=10) as sock, sock.makefile("rb") as stream:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

        def send(name, **fields):
            data = zlib.compress(json.dumps({"name": name, **fields}).encode())
            sock.sendall(struct.pack("!I", len(data)) + data)

        def receive():
            header = stream.read(4)
            _check(len(header) == 4, "DMOJ connection closed")
            (size,) = struct.unpack("!I", header)
            _check(0 < size <= 65536, "Unexpected DMOJ frame size")
            inflater = zlib.decompressobj()
            data = inflater.decompress(stream.read(size), 65536)
            _check(inflater.eof and not inflater.unused_data, "Unexpected DMOJ payload")
            return json.loads(data)

        code = f"soj{problem}r1"
        send("handshake", id="soj-local", key=key, problems=[[code, 1]], executors={"PY3": []})
        _check(receive()["name"] == "handshake-success", "Mock worker handshake failed")

        def grade():
            packet = receive()
            while packet["name"] == "ping":
                send("ping-response", when=packet["when"])
                packet = receive()
            _check(
                packet["name"] == "submission-request"
                and packet["problem-id"] == code
                and packet["language"] == "PY3"
                and packet["source"] == SOURCE,
                "Unexpected DMOJ assignment",
            )
            # DMOJ's submission-id is SOJ's attempt ID, not the public submission ID.
            job = {"submission-id": packet["submission-id"]}
            send("submission-acknowledged", **job)
            send("grading-begin", **job)
            send(
                "test-case-status",
                **job,
                cases=[{"position": i + 1, "status": 0, "time": 0, "memory": 0} for i in range(len(CASES))],
            )
            send("grading-end", **job)

        yield grade


def _notifications(core, token, sid, service_id):
    path = "/me/notifications"
    count = 0
    while True:
        page = core("GET", path, token)
        for item in page["items"]:
            if item["typeCode"] == "submission.graded" and item["resourceId"] == str(sid):
                _check(service_id is None or item["serviceId"] == service_id, "Unexpected notification service")
                count += 1
        if not page.get("nextBeforeId"):
            return count
        path = f"/me/notifications?beforeId={page['nextBeforeId']}"


def run_judge(
    core, soj, admin_delegation, student_delegation, student, control, sql, mode, judge_key, service_id=None
):
    """Test one submission and an idempotent retry. Use database timestamps for queue/grade intervals."""
    _check(mode in ("mock", "judge"), "Choose mock or judge explicitly")
    pid = prepare_problem(soj, admin_delegation)
    body = {"problemId": pid, "language": "PY3", "sourceCode": SOURCE}
    headers = {"Idempotency-Key": str(uuid.uuid4())}
    worker = _mock_worker(pid, judge_key) if mode == "mock" else nullcontext()
    with worker as grade:
        _wait(lambda: "PY3" in soj("GET", "/health")["judgeLanguages"], 60, "No PY3 worker connected")
        start = time.perf_counter()
        created = soj("POST", "/submissions", student_delegation, body, 201, headers=headers)
        submit_ms = round((time.perf_counter() - start) * 1000, 3)
        sid = int(created["id"])
        if grade:
            grade()

        def finished():
            attempt = soj("GET", f"/submissions/{sid}", student_delegation)["latestAttempt"]
            if attempt["status"] != "FINISHED":
                return False
            _check(attempt["attemptNo"] == 1 and attempt["verdict"] == "AC", "Expected AC on first attempt")
            return True

        _wait(finished, 60, "No verdict. Check worker inventory and shared problem directory")

    retry = soj("POST", "/submissions", student_delegation, body, 200, headers=headers)
    _check(retry == created, "Submission retry was not idempotent")
    detail = soj("GET", f"/submissions/{sid}/attempts/1", student_delegation)
    _check([c["verdict"] for c in detail["testCases"]] == ["AC"] * len(CASES), "Incorrect case results")
    outbox = f"""SELECT count(*) FROM judge_notification_outbox n
                 JOIN judge_attempts a ON a.id = n.attempt_id WHERE a.submission_id = {sid}"""
    _wait(lambda: sql(outbox) == "0", 30, "Notification delivery pending. Check scope, type and enrollment")
    counts = [_notifications(core, token, sid, service_id) for token in (student, control)]
    _check(counts == [1, 0], "Expected exactly one notification for the submitter and none for the control")
    durations = sql(f"""
        SELECT extract(epoch FROM a.started_at - s.submitted_at) * 1000,
               extract(epoch FROM a.finished_at - a.started_at) * 1000
        FROM submissions s JOIN judge_attempts a ON a.submission_id = s.id WHERE s.id = {sid}
    """)
    queue, grading = [round(float(ms), 3) for ms in durations.split("|")]
    return {
        "mode": mode,
        "problem_id": pid,
        "submission_id": sid,
        "verdict": "AC",
        "cases": len(CASES),
        "submit_http_ms": submit_ms,
        "queue_wait_ms": queue,
        "grading_ms": grading,
        "worker_case_ms": detail["attempt"]["timeMs"] if mode == "judge" else None,
        "student_notifications": counts[0],
        "control_notifications": counts[1],
    }
