## Start SBackEnd

프로젝트 루트에서 `./run.sh`를 실행하면 Rust 코어와 Java 게이트웨이가 함께 시작됩니다. `Ctrl+C`로 두 서버를 종료해도 PostgreSQL은 계속 실행됩니다.

| DB 실행 방식 | 설정과 명령 |
| --- | --- |
| 로컬 PostgreSQL | `backend-rust/.env`의 `DATABASE_URL`을 `127.0.0.1:5432/sbe`의 실제 계정으로 설정하고 `./run.sh`를 실행합니다. IntelliJ로 Java만 실행할 때는 루트 `.env`에 `SPRING_DOCKER_COMPOSE_ENABLED=false`를 설정하세요. |
| 프로젝트의 Docker PostgreSQL | 호스트의 5432가 비어 있거나 이 프로젝트 컨테이너가 이미 그 포트를 사용 중일 때 `./run.sh --compose`를 실행합니다. Rust의 접속 계정은 해당 볼륨을 초기화한 PostgreSQL 계정과 일치해야 합니다. |

기존 `sbe.public` 테이블을 보존하면서 **별도 스키마에서 새 코어를 초기화**할 때는 Rust가 쓰는 DB 계정으로 `sbe`에 접속해 `CREATE SCHEMA sbe_core;`를 한 번 실행합니다. 로컬 `DATABASE_URL`에 `?options=-c%20search_path%3Dsbe_core`를 붙인 뒤 실행하세요. 이미 URL에 쿼리 옵션이 있으면 `&`로 연결합니다. 기존 업무 데이터가 필요한 환경에서는 데이터 이전을 별도로 계획하세요.

```sql
-- psql에서 현재 서버의 포트와 새 코어의 SQLx 마이그레이션 적용 상태를 확인합니다.
SELECT current_database(), inet_server_port();
SELECT version, success FROM sbe_core._sqlx_migrations ORDER BY version;
```

---

## Check Using Ports

```zsh
read -r 'CORE_URL?코어 API 주소 (예: http://127.0.0.1:8080/api/sbe): '
read -rs 'ADMIN_TOKEN?관리자 accessToken (core.ops.read): '; echo
curl -fsS "${CORE_URL%/}/admin/ops/ports" -H "Authorization: Bearer $ADMIN_TOKEN" | jq
```

---

## Checking Using Permissions

```zsh
read -r 'CORE_URL?코어 API 주소 (예: http://127.0.0.1:8080/api/sbe): '
read -r 'PROJECT_ID?서비스 ID: '
read -rs 'ADMIN_TOKEN?관리자 accessToken (core.access.manage): '; echo
curl -fsS "${CORE_URL%/}/admin/services/$PROJECT_ID/permissions" -H "Authorization: Bearer $ADMIN_TOKEN" | jq
```

최대 20개씩 조회합니다. 다음 페이지가 있으면 URL 끝에 `?afterId=<nextAfterId 값>`을 붙입니다.

---

## Service Accounts

계정과 권한을 조회한 뒤, 같은 터미널에서 필요한 작업만 실행합니다.

```zsh
read -r 'CORE_URL?코어 API 주소 (예: http://127.0.0.1:8080/api/sbe): '
read -r 'PROJECT_ID?서비스 ID: '
read -rs 'ADMIN_TOKEN?관리자 accessToken (core.services.manage): '; echo
ACCOUNTS="${CORE_URL%/}/admin/services/$PROJECT_ID/accounts"
AUTH="Authorization: Bearer $ADMIN_TOKEN"
curl -fsS "$ACCOUNTS" -H "$AUTH" | jq
```

`items`에서 대상 계정의 `id`, `revision`, `scopes`를 확인합니다. 다음 페이지는 `?beforeId=<nextBeforeId 값>`으로 조회합니다.

### 권한 변경

`scopes`는 전체 목록을 교체합니다. 유지할 권한까지 JSON 배열로 입력하세요.

```zsh
read -r 'ACCOUNT_ID?서비스 계정 ID: '
read -r 'REV?계정의 최신 revision: '
read -r 'SCOPES?변경 후 전체 목록 (예: ["ports.report","meals.manage"]): '
curl -fsS -X PUT "$ACCOUNTS/$ACCOUNT_ID/scopes" -H "$AUTH" \
  --json "$(jq -n --argjson r "$REV" --argjson s "$SCOPES" '{expectedRevision:$r, scopes:$s}')" | jq
```

### 토큰 교체

교체 즉시 기존 토큰은 만료됩니다. 새 토큰이 담긴 응답은 현재 사용자만 읽을 수 있는 임시 파일에 저장합니다.

```zsh
read -r 'ACCOUNT_ID?서비스 계정 ID: '
read -r 'REV?계정의 최신 revision: '
TOKEN_FILE=$(mktemp) && curl -fsS -o "$TOKEN_FILE" -X POST "$ACCOUNTS/$ACCOUNT_ID/rotate" \
  -H "$AUTH" --json "$(jq -n --argjson r "$REV" '{expectedRevision:$r}')" && echo "응답 파일: $TOKEN_FILE"
```

응답의 `accessToken`을 해당 계정을 쓰는 각 인스턴스의 `.env`에 `SBE_SERVICE_TOKEN`으로 교체하고 재시작합니다. 적용 후 `rm "$TOKEN_FILE"`로 임시 파일을 삭제합니다.

### 계정 폐기

사용이 끝난 계정만 선택합니다. 성공 응답은 `204`이며 해당 계정의 토큰은 즉시 만료됩니다.

```zsh
read -r 'ACCOUNT_ID?폐기할 서비스 계정 ID: '
curl -fsS -o /dev/null -w '%{http_code}\n' -X DELETE "$ACCOUNTS/$ACCOUNT_ID" -H "$AUTH"
```
