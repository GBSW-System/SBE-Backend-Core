#!/bin/bash
# 로컬 PostgreSQL을 사용하는 Rust 코어와 Java 게이트웨이를 함께 실행한다.
set -eu
cd "$(dirname "$0")"

usage() {
    echo "사용법: ./run.sh [--compose]"
    echo "기본값은 127.0.0.1:5432의 PostgreSQL, --compose는 이 프로젝트의 Docker PostgreSQL입니다."
}
if [[ $# -gt 1 ]]; then usage >&2; exit 2; fi
case "${1:-}" in
    --help|-h) usage; exit 0 ;;
    --compose)
        if (echo </dev/tcp/127.0.0.1/5432) >/dev/null 2>&1 &&
           [[ "$(docker compose port postgres 5432 2>/dev/null || true)" != "127.0.0.1:5432" ]]; then
            echo "5432는 이미 다른 서버가 사용 중입니다. 로컬 PostgreSQL을 사용하려면 ./run.sh 로 실행하세요." >&2
            exit 1
        fi
        docker compose up -d --wait postgres ;;
    "")
        pg_ready=$(command -v pg_isready || true)
        if [[ -z "$pg_ready" ]]; then
            for candidate in /opt/homebrew/opt/{postgresql@18,libpq}/bin/pg_isready /usr/local/opt/{postgresql@18,libpq}/bin/pg_isready /Library/PostgreSQL/18/bin/pg_isready; do
                if [[ -x "$candidate" ]]; then pg_ready=$candidate; break; fi
            done
        fi
        if [[ -z "$pg_ready" ]]; then echo "PostgreSQL 클라이언트의 pg_isready를 PATH에 추가하세요." >&2; exit 1; fi
        if ! "$pg_ready" -q -h 127.0.0.1 -p 5432; then
            echo "127.0.0.1:5432의 PostgreSQL이 준비되지 않았습니다. 기존 로컬 DB를 시작한 뒤 다시 실행하세요." >&2
            exit 1
        fi ;;
    *) usage >&2; exit 2 ;;
esac

if [[ -z "${JAVA_HOME:-}" && -x /usr/libexec/java_home ]]; then
    JAVA_HOME=$(/usr/libexec/java_home -v 25)
    export JAVA_HOME
fi
java_cmd="${JAVA_HOME:+$JAVA_HOME/bin/}java"
# Gradle은 JAR 생성까지만 담당한다. 서버 JVM을 직접 실행해 종료 시 함께 정리한다.
./gradlew --quiet bootJar --rerun
jar=""
for candidate in build/libs/*.jar; do
    [[ -f "$candidate" && "$candidate" != *-plain.jar ]] || continue
    if [[ -z "$jar" || "$candidate" -nt "$jar" ]]; then jar=$candidate; fi
done
if [[ -z "$jar" ]]; then echo "실행할 Spring Boot JAR를 찾지 못했습니다." >&2; exit 1; fi

# Bash 3(macOS)에서도 백그라운드 작업마다 독립적인 프로세스 그룹을 만든다.
set -m
rust_pid=""
java_pid=""
stop_children() {
    trap - EXIT
    trap '' INT TERM HUP
    for pid in $rust_pid $java_pid; do kill -TERM -- "-$pid" 2>/dev/null || true; done
    for ((attempt=0; attempt<70; attempt++)); do
        alive=0
        for pid in $rust_pid $java_pid; do
            if kill -0 -- "-$pid" 2>/dev/null; then alive=1; fi
        done
        if [[ $alive -eq 0 ]]; then break; fi
        sleep 0.1
    done
    for pid in $rust_pid $java_pid; do
        kill -KILL -- "-$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
}
trap stop_children EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

(cd backend-rust && exec cargo run --locked --bin sbe-backend) &
rust_pid=$!
SPRING_DOCKER_COMPOSE_ENABLED=false "$java_cmd" -jar "$jar" &
java_pid=$!

# 먼저 끝난 프로세스의 종료 코드를 반환한다. 다른 서버는 EXIT 처리에서 종료한다.
while kill -0 "$rust_pid" 2>/dev/null && kill -0 "$java_pid" 2>/dev/null; do sleep 0.3; done
if ! kill -0 "$rust_pid" 2>/dev/null; then wait "$rust_pid"; else wait "$java_pid"; fi
