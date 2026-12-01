# 서브 백엔드 컨테이너 올리는 방법

## 조건
* 특정 포트는 사용할 수 없습니다.
  * 8080 (Java Server)
  * 50051 (gRPC Port)
  * Postgres Default SQL (5432)
  * 그 외 사용중인 포트
    * [사용중인 포트](bashCollection.md#check-using-ports)

---

## 시작하기

아래 명령은 `SBackEnd`와 `SLBE`가 나란히 있는 상위 폴더에서 시작합니다.

### 0. 계정 발급하기

`core.services.manage` 권한이 있는 관리자로 `POST /api/sbe/auth/login`에 로그인해 `accessToken`을 받습니다. 2단계까지 같은 터미널을 사용하세요.

```zsh
CORE_URL=http://127.0.0.1:8080/api/sbe
PROJECT_NAME=slbe
PROJECT_SUMMARY="학교 급식 서비스"
read -rs 'ADMIN_TOKEN?관리자 accessToken: '; echo
```

### 1. 해당 프로젝트 백엔드를 코어 백엔드에 등록하기

최초 한 번 등록합니다. `201 Created` 응답의 `id`와 `revision`으로 활성화하면 `200 OK`, `"status":"ACTIVE"`가 반환됩니다. 이미 활성 상태라면 기존 `PROJECT_ID`로 2단계부터 진행하세요.

```zsh
curl -sS -i "$CORE_URL/admin/services" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") \
  --json "$(jq -n --arg code "$PROJECT_NAME" --arg name "$PROJECT_SUMMARY" '{code:$code, name:$name}')"

read -r 'PROJECT_ID?등록 응답의 id: '
read -r 'REVISION?등록 응답의 revision: '
curl -sS -i -X PUT "$CORE_URL/admin/services/$PROJECT_ID/status" -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") \
  --json "$(jq -n --argjson r "$REVISION" '{expectedRevision:$r, active:true}')"
```

### 2. 서브 백엔드 전용 서비스 토큰 발급하기

SLBE에는 포트 보고용 `ports.report`와 학교 등록 시 사용자 권한을 확인할 `meals.manage`를 부여합니다. [사용자 권한 등록·부여](definePermissions.md)

아래 명령은 최초 한 번 실행합니다. `.env`에 `SBE_SERVICE_ID`와 `SBE_SERVICE_TOKEN`이 이미 있으면 3단계로 이동하세요. [기존 계정의 권한 변경·토큰 교체·폐기](bashCollection.md#service-accounts)

```zsh
ENV_FILE=./SLBE/.env
(
  set -eo pipefail
  umask 077
  touch "$ENV_FILE" && chmod 600 "$ENV_FILE"
  SERVICE_TOKEN=$(curl -fsS "$CORE_URL/admin/services/$PROJECT_ID/accounts" \
    -H @<(printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN") \
    --json '{"name":"slbe-local","scopes":["ports.report","meals.manage"]}' | jq -er '.accessToken | strings | select(length > 0)')
  printf '\nSBE_SERVICE_ID=%s\nSBE_SERVICE_TOKEN=%s\n' "$PROJECT_ID" "$SERVICE_TOKEN" >> "$ENV_FILE"
)
```

### 3. 서브 백엔드 실행하기

SLBE의 `.env`에서 `SBE_API_URL=http://127.0.0.1:8080/api/sbe`, `SERVER_PORT=8081`, 나이스 발급 키 `NEIS_TOKEN`을 확인합니다. 로컬 개발에서만 평문 연결을 허용하려면 SBE_ALLOW_LOOPBACK_HTTP=true를 설정하세요. 원격 코어를 쓰면 `SBE_API_URL`에 해당 HTTPS 주소를 넣으세요.

Docker Desktop과 JDK 25를 준비하고, SLBE의 `.env`에 전용 DB 비밀번호 `SLBE_DB_PASSWORD`를 설정합니다. 기존 볼륨을 사용한다면 처음 생성할 때 사용한 비밀번호를 넣으세요. Spring Boot가 Compose로 **SLBE 전용 PostgreSQL**을 띄우고, Gradle이 Java 앱을 실행합니다.

```zsh
(cd ./SLBE && ./gradlew bootRun)
```

기존 PostgreSQL을 쓰려면 SLBE 전용 DB를 준비하고 `SPRING_DATASOURCE_URL`(예: `jdbc:postgresql://127.0.0.1:5432/slbe`), `SPRING_DATASOURCE_USERNAME`, `SPRING_DATASOURCE_PASSWORD`를 환경변수로 설정합니다. 괄호 안의 `./gradlew bootRun` 앞에 `SPRING_DOCKER_COMPOSE_ENABLED=false`를 붙이세요.

### 4. 연결 확인하기

1. 새 터미널에서 [포트 조회](bashCollection.md#check-using-ports)를 실행합니다. `instances`에 `serviceCode: slbe`와 HTTP 포트 `8081`이 보이면 코어 연결에 성공한 것입니다.
2. SLBE에 등록한 학교의 숫자 ID로 급식 API를 호출합니다. 급식이 있으면 식단 목록이, 해당 날짜에 급식이 없으면 빈 배열 `[]`이 반환됩니다.

```zsh
read -r 'SCHOOL_ID?SLBE에 등록된 학교 ID: '
read -r 'MEAL_DATE?조회 날짜 (YYYY-MM-DD): '
curl -fsS "http://127.0.0.1:8081/api/slbe/schools/$SCHOOL_ID/meals?date=$MEAL_DATE" | jq
```

### 5. 시간표 서비스도 연결하기

1. 상위 폴더에서 0~2단계를 `PROJECT_NAME=stbe`, 계정 이름 `stbe-local`, scopes `["ports.report","timetable.self","timetable.manage"]`, `ENV_FILE=./STBE/.env`로 반복합니다.
2. STBE의 `.env`에 전용 DB 비밀번호 `STBE_DB_PASSWORD`를 설정하고 STBE에서 `./gradlew bootRun`을 실행합니다. 기본 포트는 8082입니다. 자체 PostgreSQL에 연결할 때는 3단계와 같이 Compose를 끄고 STBE 전용 데이터베이스의 JDBC 접속 정보를 지정하세요.
3. 시간표 서비스 ID가 17이라면 로그인한 사용자가 코어 `POST /api/sbe/me/delegations`에 `{"serviceId":17,"scope":"timetable.self"}`를 보내면 `token`을 받습니다. 이 토큰을 Bearer 헤더로 보내 `GET /api/stbe/me/week?date=2026-11-30`을 호출하세요. 수업 저장 시에는 `timetable.manage` 위임이 필요합니다.

새 Java 프로젝트의 Gradle 설정과 필수 함수는 [공통 Starter 사용법](CoreAPI.md#java)에 있습니다.

### 자주 발생하는 오류

| 증상 | 확인 방법 |
| --- | --- |
| `401 Unauthorized` | 관리자 API에는 로그인 응답의 `accessToken`, 포트 보고에는 SLBE의 `SBE_SERVICE_TOKEN`을 사용합니다. 만료·교체 여부를 확인하세요. |
| `403 Forbidden` | 등록·계정 관리에는 `core.services.manage`, 포트 조회에는 `core.ops.read`, 권한 등록·부여에는 `core.access.manage`가 필요합니다. |
| `5432: address already in use` | `lsof -nP -iTCP:5432 -sTCP:LISTEN`으로 점유 프로세스를 확인합니다. SLBE Compose는 호스트 포트를 자동 배정합니다. |
