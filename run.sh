#!/bin/bash
# 로컬 PostgreSQL을 사용하는 Rust 코어와 Java 게이트웨이를 함께 실행한다.
set -eu
cd "$(dirname "$0")"

usage() {
    echo "사용법: ./run.sh [--compose]"
    echo "기본값은 127.0.0.1:5432의 PostgreSQL, --compose는 이 프로젝트의 Docker PostgreSQL입니다."
}
# 로컬 검증에 쓰는 패치 JDK 또는 운영자가 선택한 JDK를 두 프로세스의 빌드에 사용한다.
if [[ -z "${JAVA_HOME:-}" && -x "$PWD/.gradle/jdks/sbe-jdk-25.0.5/bin/java" ]]; then
    export JAVA_HOME="$PWD/.gradle/jdks/sbe-jdk-25.0.5"
fi
if [[ -z "${JAVA_HOME:-}" && -x /usr/libexec/java_home ]]; then
    export JAVA_HOME="$(/usr/libexec/java_home -v 25)"
fi
java_cmd="${JAVA_HOME:+$JAVA_HOME/bin/}java"
if [[ $# -gt 1 ]]; then usage >&2; exit 2; fi
if [[ "${1:-}" != --help && "${1:-}" != -h ]]; then
    java_version=$("$java_cmd" -version 2>&1 | awk -F'"' 'NR==1 {print $2}')
    if ! awk -v v="$java_version" 'BEGIN {split(v,a,"."); exit !(a[1]==25 && (a[2]+0>0 || a[3]+0>=5))}'; then
        echo "JAVA_HOME에 보안 패치가 적용된 JDK 25.0.5 이상(25.x)을 지정하세요." >&2
        exit 1
    fi
fi
case "${1:-}" in
    --help|-h) usage; exit 0 ;;
    --compose)
        if (echo </dev/tcp/127.0.0.1/5432) >/dev/null 2>&1 &&
           [[ "$(docker compose port postgres 5432 2>/dev/null || true)" != "127.0.0.1:5432" ]]; then
            echo "5432는 이미 다른 서버가 사용 중입니다. 로컬 PostgreSQL을 사용하려면 ./run.sh 로 실행하세요." >&2
            exit 1
        fi
        docker compose up --build -d --wait postgres ;;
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

# .env는 각 애플리케이션이 읽는다. 명시한 TLS 경로가 있으면 실행 스크립트가 덮지 않는다.
custom_tls=false
for config in .env backend-rust/.env; do
    [[ -f "$config" ]] || continue
    if grep -Eq '^[[:space:]]*(export[[:space:]]+)?(SBE_GRPC_TLS_(CERT_FILE|KEY_FILE|CA_FILE)|sbe\.grpc\.tls\.ca-file)[[:space:]]*[=:]' "$config"; then
        custom_tls=true
    fi
    if [[ -z "${SBE_GRPC_TLS_ENABLED:-}" ]] && grep -Eiq "^[[:space:]]*(export[[:space:]]+)?(SBE_GRPC_TLS_ENABLED|sbe\.grpc\.tls\.enabled)[[:space:]]*[=:][[:space:]]*[\"']?false[\"']?[[:space:]]*(#.*)?$" "$config"; then
        custom_tls=true
    fi
done

if [[ "$custom_tls" == false && "${SBE_GRPC_TLS_ENABLED:-true}" != false && -z "${SBE_GRPC_TLS_CERT_FILE:-}${SBE_GRPC_TLS_KEY_FILE:-}${SBE_GRPC_TLS_CA_FILE:-}" ]]; then
    tls_dir="$PWD/.sbe-local-tls"
    python3 - "$tls_dir" <<'PY_TLS'
import fcntl
import os
from pathlib import Path
import ssl
import subprocess
import sys
import tempfile

directory = Path(sys.argv[1])
os.umask(0o077)
directory.mkdir(mode=0o700, exist_ok=True)
# 디렉터리 잠금은 프로세스가 끝나면 해제된다. 두 실행이 동시에 키와 인증서를 교체하지 않는다.
lock = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
if os.fstat(lock).st_uid != os.getuid():
    sys.exit("로컬 gRPC 인증서 디렉터리의 소유자를 확인하세요.")
fcntl.flock(lock, fcntl.LOCK_EX)
os.fchmod(lock, 0o700)

def openssl(*args):
    return subprocess.run(["openssl", *args], stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True).stdout

def usable(cert, key):
    if any(p.is_symlink() or not p.is_file() for p in (cert, key)):
        return False
    try:
        openssl("x509", "-in", cert, "-noout", "-checkend", "604800")
        ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER).load_cert_chain(cert, key, password="")
        return True
    except (subprocess.CalledProcessError, ssl.SSLError, OSError):
        return False

cert, key = directory / "cert.pem", directory / "key.pem"
if not usable(cert, key):
    with tempfile.TemporaryDirectory(dir=directory) as stage:
        new_cert, new_key = Path(stage) / "cert.pem", Path(stage) / "key.pem"
        openssl("req", "-x509", "-newkey", "rsa:3072", "-nodes", "-days", "365",
                "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1,IP:::1",
                "-addext", "basicConstraints=critical,CA:FALSE",
                "-addext", "keyUsage=critical,digitalSignature,keyEncipherment",
                "-addext", "extendedKeyUsage=serverAuth", "-keyout", new_key, "-out", new_cert)
        if not usable(new_cert, new_key):
            sys.exit("생성한 로컬 gRPC 인증서와 키를 검증할 수 없습니다.")
        os.replace(new_key, key)
        os.replace(new_cert, cert)
key.chmod(0o600)
PY_TLS
    export SBE_GRPC_TLS_CERT_FILE="$tls_dir/cert.pem" SBE_GRPC_TLS_KEY_FILE="$tls_dir/key.pem"
    export SBE_GRPC_TLS_CA_FILE="$SBE_GRPC_TLS_CERT_FILE"
fi
# Gradle은 JAR 생성까지만 담당한다. 서버 JVM을 직접 실행해 종료 시 함께 정리한다.
./gradlew "-Porg.gradle.java.installations.paths=${JAVA_HOME:-}" -Porg.gradle.java.installations.auto-detect=false --quiet bootJar --rerun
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
