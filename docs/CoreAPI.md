# SBE 코어 API 레퍼런스 · Java 서브 백엔드용

Java 서브 백엔드가 **Spring `RestClient`로 코어 REST API를 호출하는 방법**을 정리합니다. 각 API 표에서 경로·인증·요청 필드와 Java 응답 타입을 확인할 수 있습니다.

Java 게이트웨이와 Rust 코어 사이의 업무 gRPC 167개는 [원본 계약](../contract/proto)에 있습니다. 주요 메시지와 상태 확인 메서드 2개는 [코어 개발자용 부록](#grpc)에 정리했습니다.

실행 환경은 패치된 JDK 25.0.5 이상과 PostgreSQL 18.7 이상을 사용합니다. 코어는 마이그레이션 전에 실제 DB 서버 버전을 확인합니다. 기존 5432 서버를 사용하는 경우 먼저 데이터 백업과 DB의 마이너 버전 업데이트를 완료하세요.

Java → Rust의 기본 전송은 서버 인증 TLS입니다. `./run.sh`는 로컬 전용 인증서를 생성해 게이트웨이가 신뢰하도록 설정합니다. 별도 배포에서는 Rust에 `SBE_GRPC_TLS_CERT_FILE`·`SBE_GRPC_TLS_KEY_FILE`, Java와 CLI에 `SBE_GRPC_TLS_CA_FILE`을 지정하세요. 외부 HTTP API는 HTTPS로 공개합니다. 개발 게이트웨이의 기본 수신 주소는 `127.0.0.1`입니다.

게이트웨이의 쓰기 본문은 128 KiB, 학사 일괄 미리보기는 512 KiB까지 허용합니다. 초과하면 HTTP 413을 반환합니다. 서비스 설정 JSON은 64 KiB까지이며, 서비스별 16 MiB 이력 예산에는 중복을 제거한 본문 바이트와 리비전당 128바이트가 포함됩니다. 예산을 다 쓰면 HTTP 429가 반환되며 기존 리비전은 유지됩니다.

## 목차

1. [Java 빠른 시작 · 공통 Starter와 위임 검증](#java)
2. [호출 방법, 타입 표기, 오류](#common)
3. [계정·인증·권한](#identity) — [로그인·비밀번호](#login) · [개인정보·환경설정](#profiles) · [권한 등록·조회·부여](#permissions)
4. [서비스 등록·서비스 계정·설정 이력·포트](#services) — [서비스 등록·계정 발급](#registration) · [설정·리비전 복원](#configuration) · [포트 보고·조회](#ports)
5. [학사·조직·동아리](#academics) — [학적·배정 이력](#enrollment) · [명단·동아리·일괄 배정](#academic-catalog)
6. [학적 연동·사용자 위임](#bridge) · [공용 그룹 디렉터리와 선택 명단](#group-directory)
7. [서비스 운영·감사·모니터링](#operations) — [계정 유지보수·점검](#maintenance) · [설정 스키마·플래그](#flags) · [감사·지표](#audit)
8. [이벤트·작업 실행](#events)
9. [개인·전체·그룹·AI 채팅](#chat)
10. [알림함·공지](#communications)
11. [일정·신청 및 승인](#workflows)
12. [서비스 확장 순서와 검증 기준](#extension-plan) · [로컬 통합 실행과 성능 비교](#integration)
13. [부록 · 코어 내부 gRPC 서비스, 메서드, 메시지 타입](#grpc)

<a id="java"></a>

## Java 서브 백엔드에서 시작하기

코어 REST의 로컬 기본 주소는 `http://127.0.0.1:8080/api/sbe`입니다. 코어 API 표의 상대 경로는 이 주소를 기준으로 합니다. 예를 들어 `GET /me`의 전체 경로는 `GET /api/sbe/me`입니다. 서비스 간 gRPC 메서드는 기존 Protobuf 계약을 사용합니다.

### 1. 새 Java 서비스의 필수 연결 코드

모든 서비스는 `/api/{서비스 코드}/{리소스}` 형식의 HTTP 경로를 사용합니다. 서비스 코드는 코어에 등록한 `code`입니다. 영문 소문자로 시작하고 소문자·숫자·하이픈·밑줄을 포함해 최대 64자까지 쓸 수 있습니다.

예를 들어 코어의 포트 목록은 `GET /api/sbe/admin/ops/ports`에서 조회합니다. 업무 API의 경로와 응답은 해당 서비스의 문서에서 확인합니다.

`SBackEnd`와 서브 백엔드 체크아웃을 같은 상위 폴더에 둡니다. 새 서브 백엔드의 `settings.gradle.kts`와 `build.gradle.kts`에는 각각 아래 한 줄을 넣으세요.

```kotlin
// settings.gradle.kts
includeBuild("../SBackEnd/sbe-spring-boot-starter")
```

```kotlin
// build.gradle.kts 의 dependencies 안
implementation("com.mirukusora26.sbe:sbe-spring-boot-starter:0.3.0")
```

Spring 설정에 서비스 식별 빈을 한 번 등록합니다. Starter가 이 코드로 서블릿의 전체 경로를 설정하므로 컨트롤러에는 `/schools`처럼 리소스 경로만 적습니다.

```java
import com.mirukusora26.sbe.starter.SubBackend;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;

@Configuration(proxyBeanMethods = false)
class ServiceConfig {
    @Bean
    SubBackend subBackend() {
        return new SubBackend("sample");
    }
}
```

| 개발자가 연결할 위치 | 함수 또는 동작 |
| --- | --- |
| 애플리케이션 시작 | Spring Boot `main`이 스캔하는 설정에 `SubBackend` 빈을 등록합니다. `serviceCode()`는 등록 코드, `apiPrefix()`는 공개 경로를 반환합니다. |
| 사용자 대신 실행하는 API | 주입받은 `CoreDelegationClient.requireUser(authorization, "sample.manage")`로 요청 헤더를 검증한 뒤 업무를 실행합니다. scope는 각 핸들러에 고정합니다. 반환값은 코어가 확인한 사용자 ID(`long`)입니다. |
| 학생 전용 API | `requireStudent(authorization, requiredScope)`로 위임과 학생 계정 여부를 확인하고 반환된 사용자 ID만 사용합니다. |
| 본인의 주간 학급 배정 | `academic.placements.self`를 승인받은 서비스는 `requireAcademicWeek(authorization, monday)`를 사용합니다. 기존 시간표 서비스의 `requireTimetableWeek`도 유지합니다. 주중 반 이동이 있으면 해당 날짜의 학급을 사용합니다. |
| 포트 보고 | 서비스 토큰에 `ports.report`를 부여하면 Starter가 실제로 열린 포트를 자동 보고하고 기본 30초마다 갱신합니다. 보고 주기(`SBE_PORT_REPORT_INTERVAL`)는 90초보다 짧게 설정합니다. 마지막 보고 후 90초가 지나면 코어 목록에서 빠집니다. |

`SBE_API_URL`에는 코어 주소, `SBE_SERVICE_ID`와 `SBE_SERVICE_TOKEN`에는 해당 서비스에 발급한 값을 넣습니다. 코어 연결에는 HTTPS와 신뢰된 인증서를 사용합니다. 격리된 로컬 개발에서만 숫자 루프백 주소와 `SBE_ALLOW_LOOPBACK_HTTP=true` 조합을 사용할 수 있습니다. 컨테이너 내부 수신 포트와 공개 포트가 다르면 `SBE_PUBLISHED_HTTP_PORT`에 외부 포트를 설정하세요. TLS 프록시의 공개 프로토콜은 `SBE_PUBLISHED_HTTP_PROTOCOL=https`로 지정합니다. [서비스 등록·실행 가이드](HowToContain.md)

독립 빌드용 Starter 패키지는 SBackEnd에서 `./gradlew -p sbe-spring-boot-starter publishAllPublicationsToLocalStarterRepository`로 만들 수 있습니다. 결과는 `sbe-spring-boot-starter/build/repository`에 생성됩니다. SOJ와 SLBE는 빌드할 때 `-PsbeStarterRepository=<Maven 저장소 URL 또는 절대 경로>`를 넘기면 그 저장소에서 고정된 `0.3.0`을 가져옵니다. 이 구성에서는 SBackEnd 소스 체크아웃이 필요하지 않습니다.

### 2. 관리 기능에서 모든 페이지 읽기

다음은 관리자 전용 기능의 예입니다. `GET /admin/services/{serviceId}/permissions`는 `core.access.manage` 사용자 세션이 필요합니다.

`adminSession`에는 로그인 응답의 `accessToken` 원문을 전달하세요.

`setBearerAuth`가 `Bearer ` 접두사를 붙입니다.

<!-- file: AdminPermissionReader.java -->
```java
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;
import org.springframework.web.client.RestClient;

public record AdminPermissionReader(RestClient core) {
    public record Permission(long id, String code, String name, boolean active,
                             boolean system, Long serviceId, long revision) {}
    public record Page(List<Permission> items, Long nextAfterId) {}

    public List<Permission> listAll(long serviceId, String adminSession) {
        var result = new ArrayList<Permission>();
        Long cursor = null;
        do {
            String path = "/admin/services/{id}/permissions";
            var request = core.get();
            var page = Objects.requireNonNull((cursor == null
                    ? request.uri(path, serviceId)
                    : request.uri(path + "?afterId={cursor}", serviceId, cursor))
                    .headers(h -> h.setBearerAuth(adminSession))
                    .retrieve()
                    .body(Page.class));
            result.addAll(page.items());
            cursor = page.nextAfterId();
        } while (cursor != null);
        return List.copyOf(result);
    }
}
```

호출은 `permissionReader.listAll(serviceId, adminSession)`입니다.

반환 타입은 `List<AdminPermissionReader.Permission>`입니다.
빈 서비스는 빈 리스트를 반환합니다.

한 페이지는 최대 20개이며, 마지막 페이지의 `nextAfterId`는 null이므로 DTO에는 `Long`을 씁니다.

예를 들어 서비스 12에 대한 첫 페이지의 **실제 HTTP 본문 형태**는 다음과 같습니다.

```json
{"items":[{"id":101,"code":"service.12.items.publish","name":"항목 게시","active":true,"system":false,"serviceId":12,"revision":0}],"nextAfterId":null}
```

이 관리자 예제에는 코어 기본 주소(`/api/sbe` 포함)로 만든 Spring `RestClient`를 전달하세요. `listAll`은 각 요청에 관리자의 로그인 토큰을 붙입니다.

<a id="common"></a>

## 호출 방법과 공통 타입

로컬 REST 기본 주소는 `http://127.0.0.1:8080/api/sbe`입니다. 표의 경로를 이 주소 뒤에 붙입니다. JSON 본문에는 `Content-Type: application/json`을 사용합니다.

| 호출자 | 헤더 및 식별 방법 |
| --- | --- |
| 사용자 또는 관리자 | `Authorization: Bearer <사용자 accessToken>`. 로그인 응답에서 받습니다. 관리자 작업은 표에 명시한 권한도 필요합니다. |
| 서비스 계정 | `Authorization: Bearer <서비스 계정 accessToken>`. 해당 계정에 부여한 scope를 검사합니다. 자신의 서비스 리소스를 다루는 API는 토큰에서 소유 서비스를 식별합니다. |
| 사용자 위임 | 사용자가 위임 토큰을 발급받고, 서브 백엔드가 **서비스 계정 토큰을 헤더에**, **사용자의 위임 토큰을 본문에** 넣어 코어에 확인합니다. |
| 요청 추적 | Java가 각 HTTP 요청에 UUID를 생성합니다. 응답 헤더 `X-Request-ID`와 오류 본문의 `requestId`로 같은 요청을 찾을 수 있습니다. |

**타입 읽는 법.** 아래 REST 표는 `JSON 필드명: Java 타입` 순서로 읽습니다. 예를 들어 `{serviceId: long, nextAfterId: Long ∪ null}`은 Java에서 `record PageInfo(long serviceId, Long nextAfterId) {}`로 받을 수 있습니다. 대문자로 시작하는 응답 모델 이름은 서브 백엔드가 정의할 DTO의 예시입니다.

| REST 값 | Java DTO에서 사용할 타입·처리 |
| --- | --- |
| 필수 정수·참거짓 | 64비트는 `long`, 32비트는 `int`, 참거짓은 `boolean`입니다. 생략 가능하거나 null이 될 수 있으면 `Long`, `Integer`, `Boolean`을 씁니다. |
| 문자열·배열 | `String`, `List<T>`입니다. 숫자 배열은 `List<Long>`처럼 래퍼를 씁니다. 제네릭 응답을 직접 역직렬화할 때는 `body(new ParameterizedTypeReference<List<MyDto>>() {})`로 원소 타입을 전달합니다. |
| 날짜·시간·UUID | 날짜 문자열은 `LocalDate`(`YYYY-MM-DD`), 오프셋이 있는 시각 문자열은 `OffsetDateTime`, UUID 문자열은 `UUID`입니다. **Unix 초로 명시된 필드**의 JSON 값은 정수이고 Java 타입은 `long` 또는 `Long`입니다. |
| 임의 JSON·JSON 객체 | Spring Boot 4의 Jackson 3에서는 `tools.jackson.databind.JsonNode`, 객체만 허용할 때는 `tools.jackson.databind.node.ObjectNode`를 쓸 수 있습니다. 실제 요청에는 구조화된 JSON을 보냅니다. |
| 생략·null | `field?: T`는 키 생략 가능, `T ∪ null`은 명시적 JSON null 허용입니다. 두 상태를 구분해야 하는 PATCH는 `ObjectNode`로 작성합니다. 변경할 키만 넣고, 명시적으로 비울 때는 `putNull("필드명")`을 사용합니다. 응답에서 `node.has("필드명")`와 `node.path("필드명").isNull()`로 구분할 수 있습니다. |

`{id}`는 경로 변수, `afterId` 같은 커서는 쿼리 파라미터입니다. 명시된 예외 외에 숫자 리소스 ID는 양의 `long`입니다.

**리비전과 페이지.** 변경할 때 요구하는 `expectedRevision`은 **변경할 대상**의 현재 리비전입니다. 예를 들어 서비스 계정의 리비전과 서비스 설정의 리비전은 별개입니다. 페이지 조회는 첫 요청에서 커서를 생략하고, 응답의 다음 커서를 같은 경로의 대응하는 쿼리에 넣습니다. 다음 커서가 null이거나 생략되면 마지막 페이지입니다.

### 오류 응답

코어가 매핑한 오류 본문은 Java의 `record ApiError(String code, String requestId) {}`로 받을 수 있습니다. Spring의 `retrieve()`는 4xx·5xx에서 `RestClientResponseException`을 던집니다. 예외의 `getStatusCode()`와 응답 헤더 `X-Request-ID`로 추적하고, 본문이 코어 JSON일 때 `getResponseBodyAs(ApiError.class)`로 원인을 읽습니다. 항상 본문이 없는 `204` 호출에는 `retrieve().toBodilessEntity()`를 씁니다. 작업 수령처럼 `200`과 `204`가 모두 정상인 경우에는 `toEntity(Delivery.class)`의 상태 코드를 먼저 확인합니다. 아래는 공통 매핑이며, 각 기능의 예외 코드는 해당 절을 참조하세요.

| HTTP | 대표 `code` | 의미 |
| --- | --- | --- |
| 400 | `INVALID_ARGUMENT`, `INVALID_REQUEST_BODY` | 입력값, JSON 형식 또는 필수 필드 확인 |
| 401 | `AUTHENTICATION_REQUIRED` | 토큰 누락·만료·폐기 등 인증 오류. `WWW-Authenticate: Bearer`가 함께 올 수 있습니다. |
| 403 | `PERMISSION_DENIED`, `LOCAL_ONLY`, `BOOTSTRAP_LIMIT_REACHED` | 인증은 유효하지만 작업에 필요한 권한 부족. `POST /admin/create`는 로컬이 아닌 호출 또는 2회 한도 소진 |
| 404 | 대상별 코드 | 서비스·계정·리비전 등 요청 대상이 없음 |
| 409 | `REVISION_CONFLICT` 등 | 오래된 리비전, 중복 또는 상태 충돌. 대상의 현재 값을 다시 조회합니다. |
| 429 | `RESOURCE_EXHAUSTED` | 동시 작업 등 처리 한도 도달 |
| 502 / 503 / 504 | `UPSTREAM_ERROR` / `UPSTREAM_UNAVAILABLE` / `UPSTREAM_TIMEOUT` | 내부 호출 오류 / 코어 사용 불가 / 내부 호출 시간 초과 |

컨트롤러가 별도로 처리하는 경우(예: 로그인 본문 크기 초과)에는 다른 코드가 반환됩니다. Spring이 요청 매핑이나 HTTP 파싱 단계에서 직접 생성한 오류는 다른 본문 형식일 수 있습니다. [공통 오류 매핑](../src/main/java/com/mirukusora26/sbe/web/ApiError.java)

<a id="identity"></a>

## 계정과 인증

모든 경로 변수(`userId`, `serviceId`, `roleId`, `permissionId`, `entryId`, `sessionId`)는 필수 양의 `long`다. 권한 열의 **본인**은 유효한 사용자 세션, **계정**은 `core.accounts.manage`, **개인정보**는 `core.private.manage`, **권한관리**는 `core.access.manage`, **권한감사**는 `core.access.audit.read`가 있는 사용자 세션이다. **공개** 경로는 사용자 세션 헤더 없이 호출한다. `204`와 이 절의 `202` 응답에는 본문이 없다.

<a id="login"></a>

### 로그인·세션·비밀번호

| 메서드·경로 | 권한 | 입력 | 성공 응답과 용도 |
| --- | --- | --- | --- |
| `POST /auth/login` | 공개 | 본문 `{loginId: String, password: String}` | `200 SessionToken` · 로그인 후 8시간 세션 발급 |
| `POST /auth/logout` | 본인 | 없음 | `204` · 요청에 쓴 세션 폐기 |
| `GET /me/sessions` | 본인 | 쿼리 `afterId?: Long` | `200 Page<SessionView>` · 만료·폐기되지 않은 내 세션 목록 |
| `DELETE /me/sessions/{sessionId}` | 본인 | 경로의 세션 ID | `204` · 내 세션 한 개 폐기 |
| `DELETE /admin/users/{userId}/sessions` | 계정 | 경로의 사용자 ID | `204` · 대상의 모든 세션 폐기 |
| `POST /admin/users/{userId}/invitations` | 계정 | 본문 `{loginId: String}` | `201 Ticket` · 로그인 자격증명이 아직 없는 PENDING 또는 ACTIVE 계정에 초대 티켓 발급 |
| `POST /admin/create` | 로컬 전용 | 본문 `{loginId: String, password: String, name: String, accountType?: String}` | `201 {userId: long, loginId: String, remainingUses: int}` · 최초 관리자 계정 생성. 활성 시스템 권한 전부를 부여하며 누적 2회까지만 성공 |
| `POST /auth/activate` | 공개 | 본문 `{token: String, newPassword: String}` | `204` · 초대 티켓 사용, 로그인 자격증명 설정 및 계정 활성화 |
| `POST /auth/password-reset/requests` | 공개 | 본문 `{loginId: String}` | `202` · 관리자에게 재설정 요청. 형식이 유효한 미등록 아이디에도 같은 응답 |
| `GET /admin/password-reset/requests` | 계정 | 쿼리 `afterId?: Long` | `200 Page<User>` · 최근 24시간 이내 접수된 대기 요청, 접수 시각은 `resetRequestedAt` |
| `DELETE /admin/password-reset/requests/{userId}` | 계정 | 경로의 사용자 ID | `204` · 검토한 요청 반려. 같은 24시간 접수창의 재요청은 중복 처리 |
| `POST /admin/users/{userId}/password-resets` | 계정 | 경로의 사용자 ID | `201 Ticket` · 로그인 자격증명이 있는 ACTIVE 계정에 재설정 티켓 발급 |
| `POST /auth/password-reset/complete` | 공개 | 본문 `{token: String, newPassword: String}` | `204` · 재설정 티켓 사용, 비밀번호 변경 및 기존 세션 폐기 |
| `POST /me/password` | 본인 | 본문 `{currentPassword: String, newPassword: String}` | `204` · 현재 비밀번호 대조 후 변경. 현재 세션을 포함한 기존 세션 폐기 |

- `SessionToken` = `{accessToken: String, expiresAtUnixSeconds: long}`. `Ticket` = `{token: String, expiresAt: long}`. `SessionView` = `{id: long, createdAt: long, expiresAt: long, current: boolean}`. 시간은 Unix 초다. 로그인 응답의 `accessToken`은 후속 요청의 Bearer 값이고, `Ticket.token`은 초대·재설정 완료 본문에 넣는다. 티켓은 일회용이며 유효시간은 15분이다. 같은 사용자의 티켓을 재발급하면 이전 티켓이 교체된다.
- 로그인 아이디는 최대 100자이며 비밀번호는 UTF-8 최대 1,024바이트다. 새 비밀번호는 최소 12자이며 NUL은 허용하지 않는다. 로그인 본문이 16 KiB를 초과하면 `413 LOGIN_BODY_TOO_LARGE`, 유효하지 않은 자격증명·잠긴 계정·만료된 티켓은 `401`이다. 같은 접속 출처에서 같은 계정으로 실패하면 지연이 늘고, 첫 실패부터 15분인 창에서 5회 실패하면 해당 조합의 로그인이 제한된다. 코어는 출처당 10초에 20회까지 처리한다. 게이트웨이는 실제 연결의 원격 주소를 전달하며 프록시 뒤에서는 그 프록시를 같은 출처로 취급한다. 비밀번호 변경은 계정별 15분에 5회까지다. 로그인·티켓 발급 응답에는 `Cache-Control: no-store`가 적용된다.
- `POST /admin/create`는 Bearer 토큰 없이 호출하는 **최초 관리자 부트스트랩**이다. 연결의 양끝(원격·로컬 주소)이 루프백이고 `Host`가 `localhost`·`127.0.0.1`·`[::1]`일 때만 받으며, `X-Forwarded-For` 같은 헤더는 신뢰하지 않는다. 조건에 맞지 않으면 `403 LOCAL_ONLY`다. 예: `curl -X POST http://127.0.0.1:8080/api/sbe/admin/create -H 'Content-Type: application/json' -d '{"loginId":"root","password":"12자-이상-비밀번호","name":"관리자"}'`
  - `accountType`은 `STUDENT`·`TEACHER`·`OTHER`·`OFFICIAL`이며 생략하면 `OTHER`다. 로그인 아이디와 이름은 각각 최대 100자, 비밀번호는 최소 12자다. 본문은 16 KiB까지이며 응답에 비밀번호는 담기지 않는다.
  - 성공한 생성은 DB(`bootstrap_account_quota`)에 누적 기록되어 재시작해도 **전체 2회**까지만 허용한다. 동시 요청도 2회를 넘지 못한다. 한도를 모두 쓰면 `403 BOOTSTRAP_LIMIT_REACHED`, 로그인 아이디 중복은 `409 ACCOUNT_CONFLICT`, 입력 오류는 `400`이다. 실패한 요청은 횟수를 소모하지 않는다.
  - 만든 계정은 즉시 ACTIVE이며 활성 시스템 권한 전체(`core.access.manage` 포함)를 만료 없이 직접 허용으로 받는다. 생성은 감사 로그(`account.bootstrap_created`)와 사용자 이력에 남는다.
- 시스템·서비스 권한 보유자의 티켓 발급·사용, 계정 변경, 전체 세션 폐기에는 기간 제한 없는 접근 관리자 권한도 필요하다. 관리자는 검증된 학교 연락 채널로 소유자를 확인한 뒤 15분짜리 티켓을 전달한다.
- 활성 세션은 계정마다 10개까지 유지한다. 새 로그인이 한도를 넘으면 가장 오래된 세션이 폐기된다. 만료·폐기 세션은 주기적으로 정리한다. 배포 후 클라이언트는 세션·이력 목록을 새로 읽고 반환받은 ID와 커서를 사용한다.

<a id="profiles"></a>

### 사용자·개인정보·환경설정

| 메서드·경로 | 권한 | 입력 | 성공 응답과 용도 |
| --- | --- | --- | --- |
| `GET /me` | 본인 | 없음 | `200 User` · 내 기본 정보 |
| `GET /admin/users` | 계정 | 쿼리 `afterId?: Long, query?: String` | `200 Page<User>` · ID순 목록. query는 이름 부분 검색(최대 100자) |
| `GET /admin/users/{userId}` | 계정 | 경로의 사용자 ID | `200 User` · 특정 사용자 기본 정보 |
| `PATCH /admin/users/{userId}` | 계정 | 본문 `{expectedRevision: long, name?: String, status?: String}` | `200 User` · 이름·상태 중 하나 이상 변경. 상태가 바뀌면 세션 폐기 |
| `GET /me/preferences` | 본인 | 없음 | `200 Settings` · 내 환경설정과 revision |
| `PATCH /me/preferences` | 본인 | 본문 `PreferencesPatch` | `200 Settings` · 지정 필드만 변경 |
| `GET /me/private-profile` | 본인 | 없음 | `200 Profile` · 내 비공개 프로필 |
| `PATCH /me/private-profile` | 본인 | 본문 `ProfilePatch` | `200 Profile` · 내 비공개 프로필 변경 |
| `GET /admin/users/{userId}/private-profile` | 개인정보 | 경로의 사용자 ID | `200 Profile` · 대상 사용자 비공개 프로필 |
| `PATCH /admin/users/{userId}/private-profile` | 개인정보 | 본문 `ProfilePatch` | `200 Profile` · 대상 사용자 비공개 프로필 변경 |
| `GET /me/history` | 본인 | 쿼리 `afterId?: Long` | `200 Page<History>` · 내 계정 변경 이력 |
| `GET /admin/users/{userId}/history` | 계정 | 쿼리 `afterId?: Long` | `200 Page<History>` · 대상 사용자 계정 변경 이력 |

- `User` = `{id: long, name: String, accountType: String, status: String, revision: long, resetRequestedAt: Long ∪ null}`. `accountType`은 `STUDENT`, `TEACHER`, `OTHER`, `OFFICIAL` 중 하나다. `status`는 `PENDING`, `ACTIVE`, `INACTIVE`, `STOPPED` 중 하나다.
- `Settings` = `{theme: String, language: String, timezone: String, notifications: boolean, emailNotifications: boolean, revision: long}`. 초기값은 순서대로 `SYSTEM`, `ko-KR`, `Asia/Seoul`, `true`, `true`, `0`이다.
- `PreferencesPatch` = `{expectedRevision: long, theme?: String, language?: String, timezone?: String, notifications?: Boolean, emailNotifications?: Boolean}`. 변경 필드를 하나 이상 보낸다. 테마는 `LIGHT`, `DARK`, `SYSTEM` 중 하나다. 언어 코드는 영문·숫자·하이픈 최대 16자, 시간대는 PostgreSQL에서 인식하는 시간대 이름이다.
- `Profile` = `{schoolEmail: String ∪ null, phoneNumber: String ∪ null, birthDate: LocalDate ∪ null, revision: long, pendingSchoolEmail: String ∪ null}`. `ProfilePatch` = `{expectedRevision: long, schoolEmail?: String ∪ null, phoneNumber?: String ∪ null, birthDate?: LocalDate ∪ null}`. 변경 필드를 하나 이상 보내며 명시적인 `null`은 값을 지운다. 날짜는 `YYYY-MM-DD` 형식이다.
- 본인이 제출한 학교 이메일은 `pendingSchoolEmail`에 저장된다. 학교 담당자가 소유자를 확인하고 관리자 프로필 경로에서 주소를 확정하면 `schoolEmail`로 표시된다. 기존에 확인 기록이 없던 주소도 확인 대기 상태로 표시된다. 본인 요청으로 대기 주소를 비울 수 있다.
- `History` = `{id: long, eventType: String, actorUserId: Long ∪ null, recordedAt: long, previousStatus: String ∪ null, newStatus: String ∪ null, revision: Long ∪ null}`. `recordedAt`은 Unix 초다.

<a id="permissions"></a>

### 역할·권한·감사

| 메서드·경로 | 권한 | 입력 | 성공 응답과 용도 |
| --- | --- | --- | --- |
| `GET /admin/roles` | 권한관리 | 쿼리 `afterId?: Long` | `200 Page<Entry>` · 역할 목록 |
| `GET /admin/permissions` | 권한관리 | 쿼리 `afterId?: Long` | `200 Page<Entry>` · 전체 권한 목록 |
| `GET /admin/services/{serviceId}/permissions` | 권한관리 | 쿼리 `afterId?: Long` | `200 Page<Entry>` · 해당 서비스의 활성·비활성 권한. 미등록 서비스는 404, 등록된 권한이 없으면 빈 목록 |
| `GET /admin/roles/{entryId}` | 권한관리 | 경로의 역할 ID | `200 Entry` · 역할 한 개 |
| `GET /admin/permissions/{entryId}` | 권한관리 | 경로의 권한 ID | `200 Entry` · 권한 한 개 |
| `POST /admin/roles` | 권한관리 | 본문 `{code: String, name: String, active?: Boolean}` | `201 Entry` · 역할 등록, 기본 active=true |
| `POST /admin/permissions` | 권한관리 | 본문 `{code: String, name: String, serviceId?: Long, active?: Boolean}` | `201 Entry` · 전체 또는 서비스별 권한 등록, 기본 active=true |
| `PATCH /admin/roles/{entryId}` | 권한관리 | 본문 `EntryPatch` | `200 Entry` · 역할 이름·활성 여부 변경 |
| `PATCH /admin/permissions/{entryId}` | 권한관리 | 본문 `EntryPatch` | `200 Entry` · 권한 이름·활성 여부 변경 |
| `GET /admin/roles/{roleId}/permissions` | 권한관리 | 쿼리 `afterId?: Long` | `200 Page<Entry>` · 역할에 연결된 권한 |
| `PUT /admin/roles/{roleId}/permissions/{permissionId}` | 권한관리 | 쿼리 `expectedRevision: long` (역할 revision) | `200 Entry` · 권한 연결 후 해당 역할 반환 |
| `DELETE /admin/roles/{roleId}/permissions/{permissionId}` | 권한관리 | 쿼리 `expectedRevision: long` (역할 revision) | `200 Entry` · 연결 해제 후 해당 역할 반환 |
| `PUT /admin/users/{userId}/roles/{roleId}` | 권한관리 | 쿼리 `expiresAtUnixSeconds?: Long` | `204` · 사용자에게 역할 부여 |
| `DELETE /admin/users/{userId}/roles/{roleId}` | 권한관리 | 경로의 사용자·역할 ID | `204` · 사용자 역할 회수 |
| `PUT /admin/users/{userId}/permissions/{permissionId}` | 권한관리 | 본문 `{effect: String, expiresAtUnixSeconds?: Long}` | `204` · 사용자 직접 권한을 `ALLOW` 또는 `DENY`로 지정 |
| `DELETE /admin/users/{userId}/permissions/{permissionId}` | 권한관리 | 경로의 사용자·권한 ID | `204` · 직접 재정의 제거, 역할 기반 권한 적용 |
| `GET /me/permissions` | 본인 | 쿼리 `afterId?: Long` | `200 Page<Effective>` · 내 최종 권한 |
| `GET /admin/users/{userId}/effective-permissions` | 권한관리 | 쿼리 `afterId?: Long` | `200 Page<Effective>` · 대상 사용자의 최종 권한 |
| `GET /admin/access/audit` | 권한감사 | 쿼리 `userId?: Long, beforeId?: Long` | `200 AccessAuditPage` · 성공한 사용자 역할·직접 권한 변경을 최신 ID순으로 조회 |

- `Entry` = `{id: long, code: String, name: String, active: boolean, system: boolean, serviceId: Long ∪ null, revision: long}`. `EntryPatch` = `{expectedRevision: long, name?: String, active?: Boolean}`. 두 변경 필드 중 하나 이상 지정하며 시스템 항목 변경은 403이다.
- 코드 첫 글자는 영문 소문자이고 나머지에는 영문 소문자·숫자·점·밑줄·하이픈을 쓸 수 있다. 역할은 최대 64자, 권한은 128자다. `core.`와 `service-account.`는 예약 접두사다. 서비스 전용 권한은 `serviceId`와 코드 `service.<동일 ID>.<기능 코드>`를 함께 보낸다. 표시 이름은 최대 100자다.
- `Effective` = `{id: long, code: String, serviceId: Long ∪ null, effect: String, source: String, expiresAt: Long ∪ null}`. 직접 지정한 `USER` 결과가 역할에서 온 `ROLE` 결과에 우선한다. `effect`는 `ALLOW` 또는 `DENY`, `expiresAt`은 Unix 초다.
- `Page<T>` = `{items: List<T>, nextAfterId: Long ∪ null}`. 이 절의 해당 응답은 한 페이지 최대 20개다. 다음 요청의 `afterId`에 직전 응답의 `nextAfterId`를 전달한다.
- `AccessAuditPage` = `{entries: List<AccessAuditEntry>, nextBeforeId?: Long}`. 최대 20개이며 마지막 페이지에서는 `nextBeforeId` 필드를 생략한다. `AccessAuditEntry` = `{id: long, actorUserId: long, userId: long, action: String, resourceType: String, resourceId: long, requestId: String, occurredAtUnixSeconds: long, expiresAtUnixSeconds?: Long}`.
- 기간제 접근 관리자는 자신의 권한 만료 시각 이내에서 일반 역할·권한을 부여할 수 있다. 영구 부여·접근 관리 권한 변경·카탈로그 수정·회수에는 영구 접근 관리자 권한이 필요하다.
- 사용자 역할·권한에 만료 시각을 지정하면 미래의 Unix 초여야 한다. 비활성 항목 부여는 `409 ACCESS_TARGET_INACTIVE`, 지원하지 않는 직접 권한 효과는 `400 INVALID_PERMISSION_EFFECT`이다. 계정 디렉터리 API에서 대상 누락은 `404 ACCOUNT_TARGET_NOT_FOUND`, revision 충돌은 `409 REVISION_CONFLICT`, 중복 카탈로그 코드 등은 `409 ACCOUNT_CONFLICT`이다.

구현 근거는 [인증·권한 컨트롤러](../src/main/java/com/mirukusora26/sbe/access/SecurityController.java), [계정 디렉터리 컨트롤러](../src/main/java/com/mirukusora26/sbe/access/AccountDirectoryController.java), [Rust 계정·권한 처리](../backend-rust/src/account_directory.rs)에서 확인할 수 있다.

<a id="services"></a>

## 서비스 등록, 계정, 설정 이력, 포트

<a id="registration"></a>

### 서비스와 서비스 계정

| 메서드·경로 | 권한 | 입력 | 성공 응답과 기능 |
| --- | --- | --- | --- |
| `POST /admin/services` | `core.services.manage` | 본문 `{code: String, name: String, requiredServiceIds?: List<Long>}` | `201 ServiceSummary`. 비활성 상태로 등록합니다. |
| `GET /admin/services/{id}` | `core.services.manage` | 경로 `id: long` | `200 ServiceSummary`. 상태, 리비전, 필수 의존 서비스를 조회합니다. |
| `PUT /admin/services/{id}/status` | `core.services.manage` | 경로 `id: long`, 본문 `{expectedRevision: long, active: boolean}` | `200 ServiceSummary`. 활성화 또는 비활성화합니다. 필수 의존 서비스의 상태가 충돌하면 `409`입니다. |
| `POST /admin/services/{id}/accounts` | `core.services.manage` | 경로 `id: long`, 본문 `{name: String, scopes: List<String>}` | `201 {accountId: long, accessToken: String}`. 활성 서비스에 계정과 토큰을 발급합니다. 평문 토큰은 이 응답에서 보관하세요. |
| `DELETE /admin/services/{id}/accounts/{accountId}` | `core.services.manage` | 경로 `id: long, accountId: long` | `204`. 해당 서비스 계정의 토큰을 폐기합니다. |
| `GET /service-account/configuration` | 서비스 `configuration.read` | 경로·쿼리·본문 없음 | `200 {serviceId: long, configurationRevision: long, configuration?: JsonNode}`. 호출 계정이 소속된 서비스의 설정입니다. |

`ServiceSummary` = `{id: long, code: String, name: String, status: String, revision: long, requiredServiceIds: List<Long>}`. 등록 코드는 영문 소문자로 시작하며 소문자·숫자·하이픈·밑줄로 최대 64자입니다. 서비스와 계정의 이름은 비어 있지 않은 최대 100자, 필수 의존 ID는 최대 64개입니다. 활성화 요청은 `ACTIVE`, 비활성화 요청은 `INACTIVE`를 설정합니다. 서비스 목록·계정 scope 변경·토큰 교체는 [서비스 운영](#operations)에 있습니다.

서비스 계정의 `scopes`는 활성 전역 시스템 권한 `service-account.<scope>`에서 접두사를 뺀 값입니다. `ports.report`, `configuration.read`, `chat.send` 등이 여기에 해당합니다. 발급에는 한 개 이상 필요합니다. 서비스의 사용자 권한은 [계정·권한 카탈로그](#identity)에서 다룹니다.

<a id="configuration"></a>

### 사용자 세션으로 서비스 설정 조회·변경

아래 **읽기**는 `service.<id>.configuration.read`, **쓰기**는 `service.<id>.configuration.write` 권한입니다. `id`는 서비스 ID입니다. 읽기 응답 `Configuration`은 `{configurationRevision: long, configuration?: JsonNode}`, 쓰기 응답 `Saved`는 `{configurationRevision: long}`입니다.

| 메서드·경로 | 권한 | 입력 | 성공 응답과 기능 |
| --- | --- | --- | --- |
| `GET /services/{id}/configuration` | 읽기 | 경로 `id: long` | `200 Configuration`. 현재 설정과 리비전을 조회합니다. |
| `PUT /services/{id}/configuration` | 쓰기 | 경로 `id: long`, 본문 `{expectedRevision: long, configuration: JsonNode}` | `200 Saved`. 마지막으로 읽은 리비전과 일치하면 새 설정을 저장합니다. |
| `GET /services/{id}/configuration/revisions` | 읽기 | 경로 `id: long`, 쿼리 `beforeRevision?: Long` (>0) | `200 {revisions: List<Long>, nextBeforeRevision?: Long}`. 최신순 최대 20개, 다음 페이지는 반환된 번호 미만입니다. |
| `GET /services/{id}/configuration/revisions/{revision}` | 읽기 | 경로 `id: long, revision: long` (≥1) | `200 Configuration`. 해당 이력이 없으면 `404 REVISION_NOT_FOUND`입니다. |
| `POST /services/{id}/configuration/revisions/{revision}/restore` | 쓰기 | 경로 `id: long, revision: long` (복원할 과거 번호 ≥1), 본문 `{expectedRevision: long}` (현재 번호 ≥0) | `200 Saved`. 과거 값을 복사해 **새 리비전**을 만들며 대상이 없으면 `404 RESTORE_TARGET_NOT_FOUND`입니다. |

`configuration` 필드가 빠진 수정 요청은 `400 MISSING_CONFIGURATION`입니다. 명시한 `null`은 JSON null로 저장됩니다. DB의 SQL NULL은 조회 응답에서 필드를 생략합니다. 기대 리비전의 최초 값은 `0`도 유효합니다. [설정 REST 컨트롤러](../src/main/java/com/mirukusora26/sbe/configuration/ServiceConfigurationController.java)

<a id="ports"></a>

### 실행 중인 포트

| 메서드·경로 | 권한 | 입력 | 성공 응답과 기능 |
| --- | --- | --- | --- |
| `PUT /service-account/ports` | 서비스 `ports.report` | 본문 `{instanceId: String, ports: List<Port>}` | `200 {expiresAt: long}`(Unix 초). 이 인스턴스의 포트 전체를 교체하고 90초간 유지합니다. 빈 배열은 보고 철회이며 `expiresAt: 0`을 반환합니다. |
| `GET /service-account/ports` | 서비스 `ports.read` | 쿼리 `afterId?: Long` (>0) | `200 PortInventory`. 코어와 보고가 유효한 서비스 인스턴스를 페이지당 최대 20개 조회합니다. |
| `GET /admin/ops/ports` | 사용자 `core.ops.read` | 쿼리 `afterId?: Long` (>0) | `200 PortInventory`. 운영자가 같은 목록을 조회합니다. |

- `Port` = `{name: String, port: int}`. 이름은 `http`, `https`, `grpc`, `grpcs`, `postgresql`, `redis`, `tcp`, `udp` 중 하나, 번호는 1~65535입니다. 보고당 최대 16개이며 같은 이름·번호 쌍은 한 번만 보냅니다.
- `PortInstance` = `{serviceId: long, serviceCode: String, instanceId: String, ports: List<Port>, expiresAt: long}`. `instanceId`는 영문·숫자로 시작하고 이후 `.`, `_`, `-`도 사용 가능하며 최대 64자입니다. 다른 계정이 같은 서비스의 활성 인스턴스 ID를 사용 중이면 `409 PORT_INSTANCE_IN_USE`입니다.
- `PortInventory` = `{corePorts: List<Port>, instances: List<PortInstance>, nextAfterId: Long ∪ null}`. 기본 로컬 구성의 코어 포트는 HTTP `8080`, gRPC `50051`, PostgreSQL `5432`입니다. 응답에는 현재 연결에서 확인한 포트가 들어갑니다.

<a id="academics"></a>

## 학사와 조직

아래 API는 사용자 세션으로 호출합니다. **학사 관리자**는 `core.academics.manage` 권한이 있는 사용자입니다. 경로의 `userId`, `studentId`, `classId`, `clubId`, 카탈로그·학적의 `id`는 양의 `long`, `year`는 `int`(1–9999)입니다. 일괄 작업의 `id`만 UUID 문자열입니다. `LocalDate`는 `YYYY-MM-DD` 문자열에, `OffsetDateTime`은 UTC 오프셋을 포함한 날짜·시간 문자열에 대응합니다.

<a id="enrollment"></a>

### 사용자 프로필·학년도·학적

| 메서드·경로 | 기능·호출 권한 | 입력(경로 외) | 성공 반환 |
| --- | --- | --- | --- |
| `POST /academic/users` | 학생·교사의 활성 계정과 학사 프로필 생성 · 학사 관리자 | 본문 `{name: String, accountType: String, profileNumber: String}` | `201 {id: long}` |
| `GET /academic/users/{userId}` | 학사 프로필 조회 · 본인 또는 학사 관리자 | 없음 | `200 AcademicProfile` |
| `POST /academic/years` | 학년도 생성 · 학사 관리자 | 본문 `{year: int, startDate: LocalDate, endDate: LocalDate}` | `201 {id: long}`. 값은 학년도 번호 |
| `POST /academic/years/{year}/semesters` | 학기 생성 · 학사 관리자 | 본문 `{number: int, startDate: LocalDate, endDate: LocalDate}` | `201 {id: long}` |
| `POST /academic/years/{year}/classes` | 학급 생성 · 학사 관리자 | 본문 `{grade: int, number: int, name?: String, homeroomTeacherId?: Long}` | `201 {id: long}` |
| `PUT /academic/students/{studentId}/years/{year}/placement` | 학적 최초 생성·반 이동 · 학사 관리자 | 본문 `{classId: long, studentNumber?: Integer, expectedRevision: long, effectiveDate: LocalDate}` | `200 {enrollmentId: long, revision: long}` |
| `PUT /academic/students/{studentId}/years/{year}/status` | 해당 학년도의 학적 상태 변경 · 학사 관리자 | 본문 `{status: EnrollmentStatus, expectedRevision: long, effectiveDate: LocalDate}` | `200 {enrollmentId: long, revision: long}` |
| `GET /academic/students/{studentId}/years/{year}/placements` | 배정·상태 이력 조회 · 본인 또는 학사 관리자 | 쿼리 `beforeRevision?: Long`(양수) | `200 {placements: List<PlacementHistory>, nextBeforeRevision?: Long}`, 최신순 20건 |

- `AcademicProfile` = `{id: long, name: String, accountType: String, status: String, version: long, profileNumber?: String}`. 생성 시 `accountType`은 `STUDENT` 또는 `TEACHER`, `name`은 최대 100자, `profileNumber`는 학번 또는 교직원 번호로 최대 32자입니다. 로그인 자격 증명은 별도로 설정합니다. 조회 시 기존 `OTHER`, `OFFICIAL` 계정도 가능하며 계정 `status`는 `PENDING`, `ACTIVE`, `INACTIVE`, `STOPPED` 중 하나입니다.
- `EnrollmentStatus`는 문자열 `ENROLLED`, `LEAVE_OF_ABSENCE`, `TRANSFERRED`, `WITHDRAWN`, `COMPLETED`, `GRADUATED` 중 하나입니다. `PlacementHistory` = `{revision: long, status: EnrollmentStatus, recordedAt: OffsetDateTime, correctsRevision?: Long, classId?: Long, studentNumber?: Integer, effectiveDate?: LocalDate}`.
- 학기는 1–2, 학년은 1–3, 반·출석 번호는 1–65535입니다. 학기 기간은 해당 학년도 안에 있어야 하고 종료일은 시작일 이후여야 합니다. 반 배정 시 `studentNumber`를 생략하면 출석 번호가 비워집니다. 최초 배정의 `expectedRevision`은 0, 이후에는 최신 학적 리비전입니다. 적용일은 해당 학년도 안의 오늘(서울) 또는 과거 날짜입니다.

<a id="academic-catalog"></a>

### 학사 카탈로그·명단·동아리

**세션**은 유효한 사용자 세션, **동아리 담당자**는 학사 관리자 또는 해당 동아리의 활성 지도교사입니다. `학사페이지<T>`는 `{items: List<T>, nextAfterId: Long ∪ null}`이며 한 번에 최대 50건입니다. `목록 쿼리`는 `afterId?: Long = 0`, `year?: Integer`입니다. 부서·동아리는 학년도 없는 카탈로그이므로 목록 조회 시 `year`를 생략하세요. 카탈로그 변경용 `PATCH`는 양수 `expectedRevision: long`와 표에 명시한 수정 필드 중 하나 이상이 필요합니다.

| 메서드·경로 | 기능·호출 권한 | 입력(경로 외) | 성공 반환 |
| --- | --- | --- | --- |
| `GET /me/placement` | 내 기준일 학적 · 본인 | 쿼리 `date?: LocalDate` | `200 Placement` |
| `GET /academic/students/{studentId}/placement` | 학생의 기준일 학적 · 본인 또는 학사 관리자 | 쿼리 `date?: LocalDate` | `200 Placement` |
| `GET /academic/classes/{classId}/roster` | 기준일 재학생 명단 · 해당 반의 활성 담임 또는 학사 관리자 | 쿼리 `date?: LocalDate, afterId?: Long = 0` | `200 {classId: long, date: LocalDate, items: List<StudentRow>, nextAfterId: Long ∪ null}` |
| `GET /academic/years` | 학년도 목록 · 세션 | 목록 쿼리 | `200 학사페이지<Year>` |
| `GET /academic/semesters` | 학기 목록 · 세션 | 목록 쿼리 | `200 학사페이지<Semester>` |
| `GET /academic/classes` | 학급 목록 · 세션 | 목록 쿼리 | `200 학사페이지<Class>` |
| `GET /academic/departments` | 부서 목록 · 세션 | 목록 쿼리 | `200 학사페이지<Department>` |
| `GET /academic/clubs` | 동아리 목록 · 세션 | 목록 쿼리 | `200 학사페이지<Club>` |
| `GET /academic/years/{id}` | 학년도 상세 · 세션 | 경로의 `id`는 학년도 번호 | `200 Year` |
| `GET /academic/semesters/{id}` | 학기 상세 · 세션 | 없음 | `200 Semester` |
| `GET /academic/classes/{id}` | 학급 상세 · 세션 | 없음 | `200 Class` |
| `GET /academic/departments/{id}` | 부서 상세 · 세션 | 없음 | `200 Department` |
| `GET /academic/clubs/{id}` | 동아리 상세 · 세션 | 없음 | `200 Club` |
| `GET /academic/years/current` | 서울 오늘 날짜를 포함하는 학년도 · 세션 | 없음 | `200 Year` |
| `GET /academic/semesters/current` | 서울 오늘 날짜를 포함하는 학기 · 세션 | 없음 | `200 Semester` |
| `POST /academic/departments` | 부서 생성 · 학사 관리자 | 본문 `{code: String, name: String, type?: DepartmentType, description?: String ∪ null, active?: Boolean}` | `201 Department` |
| `POST /academic/clubs` | 동아리 생성 · 학사 관리자 | 본문 `{code: String, name: String, advisorId?: Long ∪ null, description?: String ∪ null, active?: Boolean}` | `201 Club` |
| `PATCH /academic/years/{id}` | 학년도 수정 · 학사 관리자 | 본문 `PeriodPatch`; 경로의 `id`는 학년도 번호 | `200 Year` |
| `PATCH /academic/semesters/{id}` | 학기 수정 · 학사 관리자 | 본문 `PeriodPatch` | `200 Semester` |
| `PATCH /academic/classes/{id}` | 학급 수정 · 학사 관리자 | 본문 `{expectedRevision: long, grade?: Integer, number?: Integer, name?: String ∪ null, homeroomTeacherId?: Long ∪ null, departmentId?: Long ∪ null}` | `200 Class` |
| `PATCH /academic/departments/{id}` | 부서 수정 · 학사 관리자 | 본문 `expectedRevision: long` + 부서 생성 필드 중 변경분(모두 선택) | `200 Department` |
| `PATCH /academic/clubs/{id}` | 동아리 수정 · 학사 관리자 | 본문 `expectedRevision: long` + 동아리 생성 필드 중 변경분(모두 선택) | `200 Club` |
| `PUT /academic/classes/{id}/homeroom` | 담임 지정·해제 · 학사 관리자 | 본문 `{expectedRevision: long, homeroomTeacherId: Long ∪ null}`. 두 키 모두 필수 | `200 Class` |
| `GET /academic/clubs/{clubId}/years/{year}/members` | 현재 회원 명단 · 동아리 담당자 | 쿼리 `afterId?: Long = 0` | `200 학사페이지<Member>` |
| `GET /academic/clubs/{clubId}/years/{year}/applications` | 대기 중인 신청 목록 · 동아리 담당자 | 쿼리 `afterId?: Long = 0` | `200 학사페이지<Application>` |
| `POST /academic/clubs/{clubId}/years/{year}/applications` | 활성 동아리에 가입 신청 · 본인(활성 학생) | 없음 | `200 ClubChange` |
| `PUT /academic/clubs/{clubId}/years/{year}/members/{userId}` | 대기 중인 가입 신청 승인 · 동아리 담당자 | 없음 | `200 ClubChange` |
| `POST /academic/clubs/{clubId}/years/{year}/applications/{userId}/rejection` | 대기 중인 가입 신청 거절 · 동아리 담당자 | 없음 | `200 ClubChange` |
| `DELETE /academic/clubs/{clubId}/years/{year}/members/{userId}` | 신청 취소 또는 탈퇴 · 본인 또는 동아리 담당자 | 없음 | `200 ClubChange` |
| `GET /academic/clubs/{clubId}/years/{year}/members/{userId}/history` | 한 회원의 처리 이력 · 본인 또는 동아리 담당자 | 쿼리 `afterId?: Long = 0` | `200 학사페이지<ClubHistory>` |
| `POST /academic/enrollments/{id}/corrections` | 기존 학적 이력 정정 · 학사 관리자 | 본문 `Correction` | `200 {enrollmentId: long, revision: long, correctsRevision: long}` |
| `POST /academic/batches/preview` | 입학·진급 일괄 배정 미리보기 · 학사 관리자 | 본문 `{kind: BatchKind, year: int, entries: List<BatchEntry>}` | `200 {batchId: UUID, count: int, expiresAt: OffsetDateTime, kind: BatchKind}` |
| `POST /academic/batches/{id}/apply` | 미리보기 적용 · 미리보기를 만든 학사 관리자 | 경로 `id: UUID`, 본문 없음 | `200 {batchId: UUID, items: List<BatchResult>}` |

| 학사 모델 | 필드·타입 |
| --- | --- |
| `Year` / `Semester` | `Year = {year: int, startDate: LocalDate, endDate: LocalDate, status: PeriodStatus, revision: long}`. `Semester`는 이 필드와 `id: long, number: int`를 반환 |
| `PeriodStatus` / `PeriodPatch` | 문자열 `PLANNED`, `ACTIVE`, `COMPLETED`. 수정 본문 `{expectedRevision: long, startDate?: LocalDate, endDate?: LocalDate, status?: PeriodStatus}` |
| `Class` | `{id: long, year: int, grade: int, number: int, name: String ∪ null, departmentId: Long ∪ null, homeroomTeacherId: Long ∪ null, revision: long}` |
| `Department` | `{id: long, code: String, name: String, type: DepartmentType, description: String ∪ null, active: boolean, revision: long}`. `DepartmentType`은 문자열 `ACADEMIC`(기본값), `ADMINISTRATIVE`, `OTHER` |
| `Club` | `{id: long, code: String, name: String, advisorId: Long ∪ null, description: String ∪ null, active: boolean, revision: long}`. 부서·동아리 생성 시 기본 `active=true`. 코드 32자, 이름 100자, 설명 2000자 이하 |
| `Placement` | `{studentId: long, year: int, enrollmentId: long, classId: Long ∪ null, studentNumber: Integer ∪ null, status: EnrollmentStatus, effectiveDate: LocalDate ∪ null, revision: long, currentRevision: long}`. 조회 기준일의 리비전과 현재 학적 리비전을 각각 제공 |
| `StudentRow` | `{studentId: long, name: String ∪ null, studentNumber: Integer ∪ null, revision: long}`. 기준일은 서울 오늘이며 미래 날짜는 `400`이다. 현재 담당 범위에서 벗어난 학생의 과거 명단에서 담임에게 보이는 이름은 null이다. |
| `Member` / `Application` | `Member = {userId: long, name: String, role: String, joinedAt: OffsetDateTime}`(역할 `MEMBER`, `VICE_LEADER`, `LEADER`, `ADVISOR`). `Application = {userId: long, name: String, appliedAt: OffsetDateTime}` |
| `ClubChange` / `ClubHistory` | `ClubChange = {userId: long, action: String, revision: long}`, `ClubHistory = {id: long, action: String, actorKind: String, recordedAt: OffsetDateTime}`. 이력 ID와 리비전은 동아리·학년도·학생별 순번이다. 처리 주체 `actorKind`는 `SELF`, `STAFF`, `UNKNOWN`이다. 동작은 `APPLY`, `APPROVE`, `REJECT`, `LEAVE` |
| `Correction` | `{targetRevision: long, expectedRevision: long, reason: String, effectiveDate: LocalDate, classId?: Long ∪ null, studentNumber?: Integer ∪ null}`. 두 리비전은 양수, 사유는 1–500자. 선택 필드를 생략하면 기존 값 유지, 명시적 `null`은 해당 값 해제 |
| `BatchKind` / `BatchEntry` | 문자열 `INTAKE` 또는 `PROMOTION`. 행은 `{studentId?: Long ∪ null, name?: String ∪ null, profileNumber?: String ∪ null, classId: long, studentNumber?: Integer ∪ null, effectiveDate: LocalDate, expectedRevision: long, sourceRevision?: Long ∪ null}` |
| `BatchResult` | `{studentId: long, enrollmentId: long, revision: long}` |

일괄 배정은 1–100명이며 대상 학년도의 `expectedRevision`은 0입니다. 입학은 1학년 반에 기존 `studentId` 또는 새 학생의 `name`과 `profileNumber`를 지정합니다. 진급은 기존 `studentId`와 이전 학년도의 양수 `sourceRevision`이 필요합니다. 미리보기 기본 유효시간은 15분입니다. 적용이 완료된 같은 배치를 다시 호출하면 기존 결과를 돌려줍니다.

학사 오류 코드는 대상 없음 `404 ACADEMIC_NOT_FOUND`, 중복 `409 ACADEMIC_DUPLICATE`, 리비전 불일치 `409 REVISION_CONFLICT`, 처리할 수 없는 상태·기간 `409 ACADEMIC_STATE_CONFLICT`입니다.

<a id="bridge"></a>

## 학적 연동과 사용자 위임

사용자 세션 또는 서비스 계정 토큰을 `Authorization: Bearer …`로 보내며, 어느 토큰이 필요한지는 각 행에 표시했습니다. 서비스에 허용된 명단은 학급별로 승인합니다. 경로의 `serviceId`, `classId`는 양의 `long`, `snapshotId`는 UUID 문자열입니다.

| 메서드·경로 | 기능·호출 권한 | 입력(경로 외) | 성공 반환 |
| --- | --- | --- | --- |
| `GET /admin/services/{serviceId}/roster-scopes` | 승인된 학급 조회 · 사용자 `core.academics.manage` | 쿼리 `afterClassId?: Long = 0` | `200 {revision: long, classIds: List<Long>, hasMore: boolean}`. 최대 100개, 다음 요청에는 마지막 학급 ID 사용 |
| `PUT /admin/services/{serviceId}/roster-scopes/{classId}` | 학급 승인 · 사용자 `core.academics.manage` | 본문 `{expectedRevision: long}`(0 이상) | `200 {revision: long}` |
| `DELETE /admin/services/{serviceId}/roster-scopes/{classId}` | 학급 승인 해제 · 사용자 `core.academics.manage` | 쿼리 `expectedRevision: long`(필수, 0 이상) | `200 {revision: long}` |
| `POST /service-account/roster/snapshots` | 승인된 학급 재학생 명단의 스냅샷 시작 · 서비스 `academic.roster.read` | 없음 | `200 {snapshotId: UUID, changeCursor: long, expiresAt: OffsetDateTime}` |
| `GET /service-account/roster/snapshots/{snapshotId}` | 스냅샷 명단 읽기 · 서비스 `academic.roster.read` | 쿼리 `after?: Long = 0, limit?: Integer = 50` | `200 RosterPage` |
| `GET /service-account/roster/snapshots/{snapshotId}/changes` | 스냅샷 이후 변동 조회 · 서비스 `academic.roster.read` | 쿼리 `after: long` 필수, `limit?: Integer = 50` | `200 RosterPage` |
| `POST /me/delegations` | 서비스 한 곳의 작업용 위임 토큰 발급 · 사용자 세션 | 본문 `{serviceId: long, scope: DelegationScope, classId?: Long}` | `200 {token: String, expiresAt: OffsetDateTime}` |
| `POST /service-account/delegations/resolve` | 위임 대상과 현재 권한 확인 · 해당 scope의 서비스 계정 | 본문 `{token: String, scope: DelegationScope, classId?: Long, weekOf?: LocalDate, requireStudent?: Boolean}` | `200 {userId: long, serviceId: long, classId?: Long, days?: List<DayClass>, isStudent?: Boolean}` |
| `POST /service-account/delegations/roster` | 위임으로 담당 학급의 현재 재학생 명단 조회 · 서비스 `roster.delegated` | 본문 `{token: String, scope: "roster.delegated", classId: long}`. 쿼리 `after?: Long = 0, limit?: Integer = 50` | `200 RosterPage` |

- `RosterPage = {entries: List<RosterEntry>, nextCursor: long, hasMore: boolean}`. `RosterEntry = {enrollmentId: long, revision: long, operation: String, studentId?: Long, academicYear?: Integer, classId?: Long, studentNumber?: Integer, status?: EnrollmentStatus}`. `operation`은 저장·갱신 `UPSERT` 또는 삭제 `REMOVE`입니다. `after`는 0 이상, `limit`은 1–100입니다.
- 스냅샷의 최초 목록은 `after=0`에서 시작합니다. 변경 내역의 최초 `after`에는 **스냅샷 생성 응답의 `changeCursor`**를 쓰고, 이후에는 변경 내역의 `nextCursor`를 사용합니다. 승인 범위가 바뀌거나 스냅샷이 만료되어 `404 RESOURCE_NOT_FOUND`가 오면 새 스냅샷을 요청합니다. 스냅샷은 최대 5분간 유효하며 서울 자정에 만료됩니다. 변경 커서는 해당 스냅샷에서 반환한 값만 사용합니다. 시간표 예제는 코어 재확인이 90초 이상 지연되면 로컬 명단을 숨깁니다. 승인 변경의 `expectedRevision` 불일치는 `409 SCOPE_REVISION_CONFLICT`입니다.
- `DelegationScope`는 카탈로그에서 사용자 위임이 활성화된 서비스 계정 scope입니다. 대상 서비스와 해당 scope를 가진 계정이 활성 상태여야 합니다. `roster.delegated`는 승인된 학급의 현재 담임과 양수 `classId`가 필요합니다. 다른 scope에는 `classId`를 생략합니다. 카탈로그에 사용자 권한이 연결된 경우 세션에 해당 전역 권한이 필요합니다.
- 위임 토큰은 최대 5분이고 원래 사용자 세션이 먼저 만료되면 함께 만료됩니다. 서비스가 확인할 때도 사용자 세션, 대상 서비스, scope 및 현재 권한을 다시 검사합니다. 같은 scope를 승인받은 두 서비스도 각각 자기 서비스용 위임 토큰을 사용해야 합니다.
- `requireStudent: true`를 요청하면 학생 계정에만 `isStudent: true`를 반환합니다. 다른 계정은 `403`이고, 이 옵션을 생략하면 기존 응답에서 계정 유형을 공개하지 않습니다. 학생 여부는 계정 유형으로 판단합니다. 재학 여부와 학급 배정은 별도로 확인합니다.
- 본인 학급 배정은 `academic.placements.self`로 위임합니다. 기존 `timetable.self`도 같은 조회를 지원합니다. 최상위 `classId`는 서울 기준 오늘의 학급입니다. `weekOf`를 보내면 해당 주 월요일부터 일요일까지 `DayClass = {date: LocalDate, classId?: Long}` 7개를 반환하며, 미배정일에는 `classId`가 없습니다. 일반 본인 확인용 scope에 `weekOf`를 보내면 `400`입니다.

코어 DB의 권한 카탈로그에 범위를 추가하면 같은 위임 API를 사용할 수 있습니다. 사용자 위임이 필요한 범위만 `delegation_enabled`를 활성화합니다. 별도 전역 사용자 권한을 요구하려면 `delegation_user_permission_id`에 해당 권한 ID를 연결합니다. 범위를 등록한 다음 서비스 계정 발급 또는 scope 변경 API로 해당 계정에 부여합니다.

```sql
INSERT INTO permissions (code, name, is_system, delegation_enabled)
VALUES ('service-account.sample.read', '샘플 조회 위임', true, true);
```

<a id="group-directory"></a>

### 공용 그룹 디렉터리와 선택 명단

관리자는 `core.academics.manage`로 그룹을 만들고 공유합니다. 교사는 활성 `TEACHER` 프로필과 전역 권한 `school.groups.teach`가 필요합니다. 접근 관리자가 [사용자 또는 역할에 부여](#permissions)합니다. 서비스 계정에는 교사용 `groups.teach`, 본인 확인용 `groups.self`를 필요한 범위만 부여합니다. 교사가 담당하거나 공유받은 그룹 중 **호출 서비스에도 승인된 그룹**만 조회할 수 있습니다.

`Group`은 `{groupId: long, kind: String, name: String, revision: long}`입니다. 원본 ID가 같아도 학급(`CLASS`), 동아리(`CLUB`), 학과·부서(`DEPARTMENT`)는 서로 다른 `groupId`를 가집니다. 수동 그룹은 `CUSTOM`입니다.

| 관리자 경로 | 입력 | 반환 |
| --- | --- | --- |
| `POST /admin/directory/groups/resolve` | `{kind: String, sourceId: long}` · 학급, 동아리, 학과·부서 | `200 Group` |
| `POST /admin/directory/groups` | `{name: String, userIds: List<Long>}` · 이름 1~100자, 활성 사용자 최대 5,000명 | `201 Group` |
| `PUT /admin/directory/groups/{groupId}/members` | 사용자 지정 그룹의 전체 구성원 `{expectedRevision: long, userIds: List<Long>}` · `[]`로 비움 | `200 Group` · 버전 충돌 `409` |
| `PUT /admin/directory/groups/{groupId}/teachers/{teacherId}` | `{expiresAtUnixSeconds?: Long}` · 미래 Unix 초, 생략 시 만료 없음 | `200 Group` |
| `DELETE /admin/directory/groups/{groupId}/teachers/{teacherId}` | 본문 없음 | `200 Group` |
| `PUT /admin/directory/groups/{groupId}/services/{serviceId}` | 학급 외 그룹에 `{expiresAtUnixSeconds?: Long}` | `200 Group` |
| `DELETE /admin/directory/groups/{groupId}/services/{serviceId}` | 학급 외 그룹, 본문 없음 | `200 Group` |

학급의 서비스 승인은 위의 `roster-scopes`에서 **원본 classId**로 관리합니다. 현재 학년도 담임과 동아리 지도교사는 기본 담당자입니다. 명시적 회수나 공유 만료가 기본 담당보다 우선합니다. 학급은 서울 기준 오늘 효력이 있는 배정과 정정을 사용합니다. 동아리는 현재 가입자, 학과·부서는 해당 학급 학생과 소속 교사를 포함합니다.

아래 요청은 모두 `POST`이며 서비스 계정 Bearer를 사용합니다. `token`은 `POST /me/delegations`에서 해당 서비스에 발급한 사용자 위임 토큰입니다. 교사 요청에는 `groups.teach`, 본인 요청에는 `groups.self`를 사용하고 `classId`는 생략합니다. 경로의 `D`는 `/service-account/delegations/directory`입니다.

| 경로 | JSON 본문 | 반환 |
| --- | --- | --- |
| `D/groups/search` | `{token: String, kind?: String, query?: String, afterId?: Long, limit?: Integer}` | `200 {items: List<{groupId: long, kind: String, name: String}>, nextAfterId?: Long}` |
| `D/groups/{groupId}/members` | `{token: String, query?: String, afterId?: Long, limit?: Integer}` | `200 People` |
| `D/users/search` | `{token: String, query?: String, afterId?: Long, limit?: Integer}` · 이름 일부, 정확한 학번 또는 사용자 ID | `200 People` |
| `D/users/resolve` | `{token: String, userIds: List<Long>, afterId?: Long, limit?: Integer}` · 1~500명, 범위 밖 ID가 섞이면 전체 거절 | `200 People` |
| `D/selections/resolve` | `{token: String, groupIds?: List<Long>, userIds?: List<Long>, excludeUserIds?: List<Long>, mode: String, limit?: Integer}` | `200 People`과 `selectionId: String`(UUID) |
| `/service-account/directory/selections/{selectionId}/members` | `{token?: String, afterId?: Long, limit?: Integer}` · 서비스 계정의 `groups.teach`로 재조회 | `200 People`과 같은 `selectionId` |
| `D/my-selections` | `{token: String}` · 일반 사용자 본인 | `200 {selectionIds: List<String>}` · 현재 서비스에서 본인이 포함된 유효한 선택만 |

- `People`은 `{items: List<{userId: long, name: String}>, nextAfterId?: Long}`입니다. 검색어는 최대 100자, 페이지 기본 크기는 100, 허용 범위는 1~500입니다. `afterId`는 직전 응답의 `nextAfterId`이고 마지막 페이지에서는 이 필드를 생략합니다.
- 선택은 그룹 최대 100개와 직접 지정 사용자 최대 500명의 합집합에서 중복과 제외(최대 500명)를 뺍니다. 그룹 또는 직접 지정은 하나 이상 필요합니다. 직접 지정은 현재 승인된 그룹의 구성원만 가능하며, 선택한 그룹 우선·그룹 ID순으로 근거 하나를 기록합니다.
- `SNAPSHOT`은 생성 시점 구성원을 고정합니다. `SYNC`는 매번 현재 그룹을 반영하며 직접 지정한 사용자와 제외는 유지합니다. 제외가 가장 우선합니다. 가입·탈퇴가 있을 때 전체 동기화는 첫 페이지부터 다시 읽습니다.
- 교사가 명단을 열면 **매 페이지**에 현재 교사의 `groups.teach` 위임을 `token`으로 보냅니다. 원 교사와 조회 교사, 서비스 모두 선택한 그룹과 직접 지정의 근거 그룹 전체에 대해 현재 승인을 받아야 합니다. 공동 담당자나 새 소유자도 동일합니다. 위임 오류·권한 거부 시 토큰을 빼고 재시도하지 않습니다.
- 사용자 요청과 독립된 서비스 동기화만 `token`을 생략합니다. 이때도 원 교사와 서비스의 권한은 확인합니다. 명시적 `null`은 `400`, 빈 문자열과 다른 scope의 위임은 `401`입니다.
- 서비스에는 `selectionId`만 저장합니다. 코어는 원 교사와 서비스 ID, 선택의 근거를 보관하고 위임 토큰은 보관하지 않습니다. 다음 페이지부터 재조회 경로를 사용합니다. 비활성 사용자는 두 모드 모두 제외합니다.
- 승인된 빈 명단은 `200`과 `items: []`입니다. 교사 정지·권한 회수 또는 필요한 공유 만료·회수 시 재조회는 `403`이고 본인 목록에서 빠집니다. 타 서비스의 선택 ID는 `404`입니다. 응답이 거부되면 이전에 받은 명단으로 계속 접근을 허용하지 않습니다.

**명단 조회 검증.** PostgreSQL 18.7의 별도 DB에 합성 계정 24,100개, 배정 이력 72,000건, 선택 20,000건, 고정 명단 120만 행을 넣었습니다. 초기 구현과 같은 권한 조건에서 반별 후보를 먼저 좁히고 본인 선택은 사용자·그룹 인덱스로 찾도록 바꿨습니다. 학과, 한 학급, 여러 학급, 수동 그룹, 혼합 그룹, 학번 검색, 본인 선택, 동기화, 고정 명단 9가지 조회 결과가 모두 일치했습니다.

| SQL 실행 시간 중앙값 | 초기 구현 | 변경 후 |
| --- | ---: | ---: |
| 학과 구성원 | 69.72 ms | 14.57 ms |
| 5개 학급 합집합 | 19.77 ms | 5.98 ms |
| 본인 선택 ID | 5.28 ms | 1.33 ms |
| 동기화 명단 | 1.24 ms | 0.41 ms |
| 고정 명단 | 1.14 ms | 0.35 ms |

같은 데이터의 두 복사본에서 `EXPLAIN (ANALYZE, BUFFERS, TIMING OFF)`를 1회 예열 후 9회 실행했습니다. 페이지 요청은 첫 100명과 다음 페이지 확인용 1명을 조회했습니다. 수치는 DB 실행 시간이며 쿼리 계획, HTTP, gRPC, 네트워크 시간은 제외했습니다.

<a id="operations"></a>

## 서비스 운영과 감사

<a id="api-docs"></a>

### 관리자용 코어·서브 백엔드 API 문서

`GET /api/sbe/admin/api-docs`에서 코어 계정으로 로그인하면 코어와 운영 설정에 등록된 서비스의 OpenAPI 문서를 볼 수 있습니다. `SBE Core`는 첫 항목에 표시됩니다. 서비스 목록과 문서 본문을 읽을 때마다 로그인 세션과 `core.ops.read` 권한을 검사합니다.

서비스를 고르고 Swagger UI에서 엔드포인트를 펼치면 파라미터의 위치·타입·필수 여부, 요청 본문, 상태별 응답, 예제, 스키마를 볼 수 있습니다. 표시되는 상세 항목은 각 서비스의 명세에 따릅니다. 이 화면은 조회 전용이며 원본 OpenAPI JSON을 다운로드할 수 있습니다.

| 메서드·경로 | 성공 응답 |
| --- | --- |
| `GET /admin/api-docs/catalog` | `200 {sources: [{code: String, name?: String}]}` |
| `GET /admin/api-docs/catalog/sbe` | `200` · 코어의 OpenAPI 3 JSON |
| `GET /admin/api-docs/catalog/{code}` | `200` · 선택한 서비스의 OpenAPI 3 JSON |
| `GET /admin/api-docs/catalog/{code}/status` | `200 {registryStatus: String, activePorts: int[], lastPortReportAt?: long, lastFetchAt?: long, lastFetchResult: String, latestRevision?: long}` |
| `GET /admin/api-docs/catalog/{code}/revisions` | `200 {items: [{revision: long, recordedAt: long, sha256: String}]}` |
| `GET /admin/api-docs/catalog/{code}/revisions/{revision}` | `200` · 해당 리비전의 OpenAPI 3 JSON |

코어는 관리자가 실제 명세를 가져올 때 결과와 마지막 확인 시각을 저장합니다. 시각 필드는 Unix 초이며 기록이 생기기 전에는 응답에서 생략됩니다. 조회 결과는 `UNSPECIFIED`, `OK`, `UNREACHABLE`, `AUTH_FAILED`, `TIMEOUT`, `INVALID_DOCUMENT`, `BUSY` 중 하나입니다. 현재 포트는 유효한 보고만 표시합니다. 명세를 비교할 때 Springdoc이 자동 생성한 주소를 제외하고, 실제 명세가 이전 내용과 다르면 리비전을 추가합니다. 서비스마다 최근 20개를 보관합니다.

각 저장소의 PR에서 실행 파일로 OpenAPI를 생성해 저장된 명세와 일치하는지 확인하고 이전 버전과 비교합니다. 새 필수 파라미터·속성, 응답 삭제, 스키마 타입 변경 등을 검사합니다. 코어는 `contract/openapi/sbe.json`과 기존 서비스 명세의 호환성을 확인합니다. 신규 서브 백엔드의 빌드와 명세 검증은 해당 서비스 저장소에서 수행합니다.

SOJ·SLBE의 명세는 각 저장소의 `contract/openapi/<code>.json`에서 관리합니다. 로컬 PostgreSQL의 전용 테스트 DB(`soj_test` 또는 `slbe_test`)로 `SPRING_DATASOURCE_URL=jdbc:postgresql://127.0.0.1:<port>/<code>_test`, `SPRING_DATASOURCE_USERNAME`, `SPRING_DATASOURCE_PASSWORD`를 설정합니다. 각 서비스 루트에서 `./gradlew bootJar` 후 `python3 ci/check_openapi.py --write`로 갱신하고 `python3 ci/check_openapi.py --base "$(git rev-parse HEAD)"`로 비교합니다. 이 검사는 별도 임시 디렉터리에서 일회용 문서 토큰으로 실행합니다.

코어의 `.env`에 서비스 코드별 주소와 토큰을 설정합니다. 아래 `example`을 등록할 서비스 코드로 바꾸고 서비스마다 두 줄을 추가합니다. 기존 개별 서비스 환경 설정도 이 키로 옮기세요.

```properties
sbe.api-docs.sources.example.origin=http://127.0.0.1:8090
sbe.api-docs.sources.example.token=${EXAMPLE_DOCS_TOKEN}
```

`EXAMPLE_DOCS_TOKEN`에는 서브 백엔드의 `SBE_DOCS_SOURCE_TOKEN`과 같은 값을 설정합니다. 코어는 지정한 주소의 `/api/{code}/v3/api-docs`에 문서를 요청합니다. 원격 주소에는 HTTPS를 사용합니다. 설정을 바꾼 후 관련 서비스를 재시작합니다. 문서를 가져올 수 없으면 해당 명세 요청은 `502` 또는 `504`를 반환합니다.

#### 같은 네트워크에서 접속

문서 사이트를 다른 기기에서 열려면 코어의 `.env`에 아래 설정을 추가합니다. 코어의 기본 HTTP 리스너는 루프백 주소에 둡니다.

```dotenv
SBE_DOCS_LAN_IP=192.168.1.50
SBE_DOCS_LAN_PORT=8443
SBE_DOCS_LAN_TLS_CERT_FILE=/absolute/path/to/.sbe-local-tls-docs/cert.pem
SBE_DOCS_LAN_TLS_KEY_FILE=/absolute/path/to/.sbe-local-tls-docs/key.pem
```

IP는 코어가 실행되는 기기의 실제 사설 IPv4로 바꿉니다. 그 IP로 발급된 HTTPS 인증서가 없다면 코어 프로젝트에서 `bash scripts/setup-docs-lan-tls.sh 192.168.1.50`을 실행합니다. 같은 네트워크의 접속 기기에 생성된 `.sbe-local-tls-docs/ca.pem`을 신뢰할 인증서로 등록한 후, 코어를 재시작하고 `https://192.168.1.50:8443/api/sbe/admin/api-docs`를 엽니다.

이 포트에는 문서 화면과 로그인·로그아웃에 필요한 경로만 열립니다. 문서 명세를 읽을 때는 `core.ops.read` 권한이 필요합니다. 기능을 끄려면 `SBE_DOCS_LAN_IP`를 비우고 코어를 재시작합니다.

아래 두 절은 모두 `Authorization: Bearer <토큰>` 헤더가 필요하다. **관리**는 `core.services.manage`가 있는 사용자 세션, **계정**은 해당 서비스 계정 토큰이다. 경로의 `{serviceId}`, `{accountId}`, `{windowId}`, `{jobId}`는 모두 양의 `long`다. 별도 입력이 없는 GET·DELETE·claim 요청에는 본문을 보내지 않는다.

**운영 목록의 페이지 규칙** — `이전ID페이지<T>` 응답은 `{items: List<T>, nextBeforeId: Long ∪ null}`이다. ID 내림차순으로 최대 20건을 반환한다. 표의 **목록 쿼리**는 `beforeId?: Long`를 뜻한다. 첫 페이지에서는 생략하고, 다음 페이지에서는 응답의 `nextBeforeId`를 쓴다. 시각을 나타내는 `long` 값은 Unix 초다.

<a id="maintenance"></a>

### 서비스·계정·점검

| 메서드와 경로 | 기능 | 인증 | 입력 | 성공 응답 |
|---|---|---|---|---|
| `GET /admin/services` | 등록된 서비스 목록 | 관리 | 목록 쿼리 | 200 `이전ID페이지<서비스목록항목>` |
| `PUT /admin/services/{serviceId}/metadata` | 이름과 설명 교체 | 관리 | 본문 `{expectedRevision: long, name: String, description?: String ∪ null}`. 서비스 revision, 이름 1~100자, 설명 최대 2,000자. 설명 생략·null은 기존 설명 삭제 | 200 `버전` |
| `PUT /admin/services/{serviceId}/dependencies` | 필수 의존 서비스 목록 전체 교체 | 관리 | 본문 `{expectedRevision: long, requiredServiceIds: List<Long>}`. 서비스 revision, 최대 64개, 빈 배열로 해제 | 200 `버전` |
| `GET /admin/services/{serviceId}/accounts` | 서비스 계정과 scope 목록 | 관리 | 목록 쿼리 | 200 `이전ID페이지<계정목록항목>` |
| `PUT /admin/services/{serviceId}/accounts/{accountId}/scopes` | 계정의 scope 전체 교체 | 관리 | 본문 `{expectedRevision: long, scopes: List<String>}`. **계정** revision과 유지할 전체 목록, 빈 배열로 모두 해제 | 200 `버전` |
| `POST /admin/services/{serviceId}/accounts/{accountId}/rotate` | 새 토큰 발급 및 기존 토큰 즉시 무효화 | 관리 | 본문 `{expectedRevision: long}`. **계정** revision | 200 `{accountId: long, accessToken: String, revision: long}` |
| `GET /admin/services/{serviceId}/maintenance` | 서비스 점검 일정 목록 | 관리 | 목록 쿼리 | 200 `이전ID페이지<점검>` |
| `POST /admin/services/{serviceId}/maintenance` | 점검 구간 예약 | 관리 | 본문 `{startAt: long, endAt: long, reason: String}`. 종료는 시작 이후이자 현재보다 미래. 사유 1~2,000자 | 200 `버전` (점검 ID, 초기 revision 1) |
| `PUT /admin/services/{serviceId}/maintenance/{windowId}/status` | 점검 상태 전환 | 관리 | 본문 `{expectedRevision: long, status: String}`. 점검 revision. `SCHEDULED → RUNNING/CANCELLED`, `RUNNING → COMPLETED/CANCELLED`. 시작은 예약 구간 안에서 가능 | 200 `버전` |
| `GET /admin/services/{serviceId}/readiness` | 서비스 상태·필수 의존성·점검 여부로 준비 상태 계산 | 관리 | 경로만 | 200 `{serviceId: long, serviceStatus: String, catalogReady: boolean, inactiveDependencies: List<Long>, underMaintenance: boolean}` |

| 응답 타입 | JSON 필드 |
|---|---|
| 버전 | `{id: long, revision: long}`. 수정한 리소스의 ID와 새 revision |
| 서비스목록항목 | `{id: long, code: String, name: String, description: String ∪ null, status: String, revision: long}`. DB 상태값은 `ACTIVE`, `INACTIVE`, `MAINTENANCE`, `DEPRECATED` |
| 계정목록항목 | `{id: long, name: String, status: String, revision: long, createdAt: long, scopes: List<String>}`. 상태값은 `ACTIVE`, `INACTIVE`, `REVOKED` |
| 점검 | `{id: long, startAt: long, endAt: long, reason: String, status: String, revision: long}` |

<a id="flags"></a>

### 설정 스키마·기능 플래그

| 메서드와 경로 | 기능 | 인증 | 입력 | 성공 응답 |
|---|---|---|---|---|
| `GET /admin/services/{serviceId}/configuration/schema` | 설정 스키마 조회 | 관리 | 경로만 | 200 `{revision: long, schema: 설정스키마 ∪ null}` |
| `PUT /admin/services/{serviceId}/configuration/schema` | 스키마 지정 또는 제거 | 관리 | 본문 `{expectedRevision: long, schema: 설정스키마 ∪ null}`. **스키마** revision, 필드 필수, null이면 해제 | 200 `버전` (서비스 ID, 새 스키마 revision) |
| `POST /admin/services/{serviceId}/configuration/validate` | 현재 스키마로 후보 설정 검증 | 관리 | 본문 `{configuration: JsonNode}`. 필드 필수, null 포함 모든 JSON 타입, 직렬화 후 최대 1 MiB | 200 `{valid: boolean, schemaRevision: long}`. 규칙 불일치는 `valid: false` |
| `GET /admin/services/{serviceId}/features` | 지정 서비스의 기능 플래그 조회 | 관리 | 목록 쿼리 | 200 `이전ID페이지<기능>` |
| `GET /service-account/features` | 호출 계정 소속 서비스의 기능 플래그 조회 | 계정 `configuration.read` | 목록 쿼리 | 200 `이전ID페이지<기능>` |
| `PUT /admin/services/{serviceId}/features/{code}` | 플래그 생성·변경 | 관리 | 경로 `code: String` (1~128자, 영문 소문자·숫자·점·밑줄·하이픈). 본문 `{expectedRevision: long, name: String, enabled: boolean}`. 새 코드면 revision 0, 기존이면 플래그 revision. 이름 1~100자 | 200 `버전` (플래그 ID와 revision) |

**설정스키마**는 최대 65,536바이트의 JSON 객체다.

필수 필드 `type: String`의 값은 `"object"`다.

선택 필드는 `properties?: Map<String, PropertyType>`, `required?: List<String>`, `additionalProperties?: Boolean`이다.

`PropertyType = {type: String}`이며 속성의 `type`은 `object`, `array`, `string`, `integer`, `number`, `boolean`, `null` 중 하나다.

**기능**은 `{id: long, code: String, name: String, enabled: boolean, revision: long}`다.

<a id="audit"></a>

### 감사·운영 지표

| 메서드와 경로 | 기능 | 인증 | 입력 | 성공 응답 |
|---|---|---|---|---|
| `GET /admin/audit` | 일반 감사 기록 조회 | 사용자 `core.audit.read` | 감사 쿼리 | 200 `이전ID페이지<감사기록>` |
| `GET /admin/privacy/access` | 개인정보 수정·열람과 학사·명단 접근 감사 조회 | 사용자 `core.privacy.audit.read` | 감사 쿼리 | 200 `이전ID페이지<감사기록>` |
| `GET /admin/ops/metrics` | 작업·이벤트 대기열과 DB 풀 지표 | 사용자 `core.ops.read` | 없음 | 200 `운영지표` |
| `GET /admin/ops/readiness` | 코어의 DB 연결을 사용하는 요청이 처리되는지 확인 | 사용자 `core.ops.read` | 없음 | 200 `{databaseReady: boolean}`. 성공 시 true |

- **감사 쿼리** — `beforeId?: Long`, `actorUserId?: Long`, `targetUserId?: Long`, `serviceId?: Long`, `requestId?: String`(UUID), `from?: Long`, `until?: Long`. 시각 범위는 `from ≤ occurredAt < until`. 양쪽을 지정하면 `from < until`이어야 한다.
- **감사기록** — `{id: long, actorType: String, actorUserId: Long ∪ null, serviceId: Long ∪ null, action: String, result: String, resourceType: String ∪ null, resourceId: String ∪ null, requestId: String ∪ null, occurredAt: long, actorServiceAccountId?: Long, targetServiceAccountId?: Long, permissionId?: Long, previousStatus?: String, newStatus?: String, revision?: Long}`. `result`는 `SUCCESS`, `FAILURE`, `DENIED` 중 하나다.
- 학급 명단·본인 배정 위임은 발급·사용 시점에 개인정보 접근으로 분류합니다. 일반 감사에서는 `resourceId`를 가립니다. 서비스의 권한을 회수해도 과거 기록의 분류와 마스킹은 유지합니다.
- **운영지표** — `{waitingJobs: long, runningJobs: long, deadLetterJobs: long, waitingEvents: long, deadLetterEvents: long, oldestReadyJobAgeSeconds: long, poolSize: long, idleConnections: long}`.
- 버전 불일치는 `409 REVISION_CONFLICT`. 순환 의존, 닫혔거나 겹치는 점검 구간, 기존 설정과 새 스키마의 충돌 등은 `409 OPERATION_PRECONDITION_FAILED`다. 계정 scope 교체와 토큰 교체에는 활성 서비스와 활성 계정이 필요하다.

<a id="events"></a>

## 이벤트와 작업 실행

구독 관리와 실패 작업 재실행에는 관리자 세션을, 예약과 수령에는 서비스 계정 토큰을 사용한다. **목록 쿼리**와 **이전ID페이지**는 [운영 목록 규칙](#operations)을 따른다.

| 메서드와 경로 | 기능 | 인증 | 입력 | 성공 응답 |
|---|---|---|---|---|
| `GET /admin/events/types` | 구독 가능한 이벤트와 스키마 버전 조회 | 관리 | 없음 | 200 `List<EventType>` (`EventType = {type: String, version: int}`) |
| `GET /admin/services/{serviceId}/subscriptions` | 서비스가 구독한 이벤트 유형 조회 | 관리 | 경로만 | 200 `List<String>` |
| `GET /service-account/subscriptions` | 호출 계정 소속 서비스의 구독 조회 | 계정 `events.consume` | 없음 | 200 `List<String>` |
| `PUT /admin/services/{serviceId}/subscriptions/{eventType}` | 활성 서비스의 이벤트 구독 시작 | 관리 | 경로 `eventType: String`. 현재 `academic.student.class_changed` 지원 | 204 본문 없음 |
| `DELETE /admin/services/{serviceId}/subscriptions/{eventType}` | 구독 해제 및 해당 구독의 대기·실행 중 작업 취소 | 관리 | 경로 `eventType: String` | 204 본문 없음 |
| `POST /service-account/jobs` | 서비스 작업 예약 | 계정 `jobs.schedule` | 본문 `{taskKey: String, runAtUnixSeconds: long, idempotencyKey: String}`. 키는 영문자·숫자와 `._-:`를 허용하고 길이는 각각 1~64자, 1~128자. 예약은 최대 30일 뒤까지 가능하며 과거 시각은 즉시 실행 대상으로 처리 | 200 `{jobId: long}`. 같은 서비스에서 같은 키·작업·예약 시각으로 재요청하면 같은 ID |
| `DELETE /service-account/jobs/{jobId}` | 소속 서비스의 예약 작업 취소 | 계정 `jobs.schedule` | 경로만 | 204 본문 없음. 이미 취소된 작업도 204 |
| `GET /service-account/jobs/{jobId}` | 소속 서비스 작업 상태 확인 | 계정 `events.consume` | 경로만 | 200 `{jobId: long, status: String, attempts: long, maxAttempts: long, availableAtUnixSeconds: long}` |
| `POST /service-account/jobs/claim` | 현재 실행 가능한 작업 1건을 리스로 수령 | 계정 `events.consume` | 없음 | 200 `작업전달`, 수령할 작업이 없으면 204 본문 없음 |
| `POST /service-account/jobs/{jobId}/ack` | 작업 완료 확정 | 계정 `events.consume` | 본문 `{leaseToken: String}`. claim으로 받은 UUID | 204 본문 없음 |
| `POST /service-account/jobs/{jobId}/nack` | 실패를 알리고 재시도 또는 최종 실패로 전환 | 계정 `events.consume` | 본문 `{leaseToken: String}`. claim으로 받은 UUID | 204 본문 없음 |
| `GET /service-account/jobs` | 소속 서비스의 작업 목록 | 계정 `events.consume` | 목록 쿼리, `status?: String` | 200 `이전ID페이지<작업>` |
| `GET /service-account/jobs/{jobId}/attempts` | 소속 서비스 작업의 시도 이력 | 계정 `events.consume` | 목록 쿼리 | 200 `이전ID페이지<작업시도>` |
| `GET /admin/services/{serviceId}/jobs` | 지정 서비스의 작업 목록 | 관리 | 목록 쿼리, `status?: String` | 200 `이전ID페이지<작업>` |
| `GET /admin/services/{serviceId}/jobs/{jobId}/attempts` | 지정 서비스 작업의 시도 이력 | 관리 | 목록 쿼리 | 200 `이전ID페이지<작업시도>` |
| `POST /admin/services/{serviceId}/jobs/{jobId}/redrive` | 활성 서비스의 최종 실패 작업을 다시 대기열에 넣기 | 관리 | 본문 `{expectedAttempts: long}`. 현재 시도 횟수 0 이상 | 200 `{id: long, revision: long}`. 여기서 `revision`은 재실행 요청 시의 시도 횟수 |

| 응답 타입 | JSON 필드 |
|---|---|
| 작업 | `{id: long, type: String, status: String, attempts: long, maxAttempts: long, availableAt: long, errorCode: String ∪ null}`. 목록의 `type`은 예약이면 `service.task`, 학사 이벤트 전달이면 `school.event.delivery` |
| 작업시도 | `{id: long, number: long, status: String, startedAt: long, finishedAt: Long ∪ null, errorCode: String ∪ null}`. 시도 상태는 `RUNNING`, `SUCCESS`, `FAILED`, `TIMEOUT`, `CANCELLED` |
| 작업전달 | `{jobId: long, eventId: String ∪ null, eventType: String, eventVersion: int, payload: ObjectNode, attempt: long, leaseToken: String, leaseUntilUnixSeconds: long}`. 예약은 `eventId=null`. 이벤트 ID와 리스 토큰은 UUID 문자열 |

- 작업의 `status` 응답·목록 필터 값은 `PENDING`, `RUNNING`, `COMPLETED`, `FAILED`, `CANCELLED`, `DEAD_LETTER`다. 오류 코드는 `LEASE_EXPIRED`, `WORKER_RETRY`, `OTHER` 또는 null이다.
- 서비스별 활성 예약은 256건, 최근 24시간 신규 예약은 1,024건까지 가능합니다. 종료된 예약과 멱등 키는 30일간 보관합니다. 실행 가능한 예약과 학사 이벤트가 함께 있으면 두 종류를 번갈아 전달합니다.
- **전달 payload** — `academic.student.class_changed` v1은 `{student_id: long, academic_year: int, previous_class_id: Long ∪ null, class_id: long, revision: long}`, `service.task` v1은 `{taskKey: String}`이다. 현재 승인된 학급 ID만 전달하며 승인 범위를 떠난 학생은 v2에서 `class_id=null`과 마지막 `revision`으로 배정을 해제한다. 양쪽 모두 범위 밖이면 전달하지 않는다. 재전달 시 같은 `eventId`를 유지한다.
- 구독 시작을 비활성 서비스에 요청하면 `409 SERVICE_INACTIVE`다. 같은 멱등 키로 예약 내용을 바꾸거나, 만료·교체된 리스를 제출하면 `409 JOB_CONFLICT`다. 소속 서비스에서 찾을 수 없는 단건 작업은 `404 JOB_OR_SERVICE_NOT_FOUND`다.

Java에서 서비스 토큰을 설정하면 Starter의 `CoreJobsClient`를 주입받을 수 있습니다. `schedule`에는 같은 작업을 재시도할 때 동일한 멱등 키를 사용합니다. `claim`으로 받은 작업은 실제 처리가 끝난 뒤 `ack`하고, 처리가 실패하면 `nack`합니다. 같은 작업이 다시 전달될 수 있으므로 실제 처리도 작업 ID 또는 이벤트 ID 기준으로 중복을 방지합니다.

<a id="chat"></a>

## 채팅

아래 경로에는 `/api/sbe`를 붙이고 사용자 로그인 세션을 `Authorization: Bearer <accessToken>`으로 보냅니다. 개인 방은 두 사용자만, 그룹 방은 멤버만, AI 방은 만든 사용자만 채팅 기록을 읽을 수 있습니다. 전체 방은 활성 사용자 모두에게 열려 있습니다.

| 메서드·경로 | 입력 | 성공 응답 |
| --- | --- | --- |
| `GET /chat/rooms` | 쿼리 `beforeId?: long, limit?: int` | `200 {rooms: Room[], nextBeforeId: long 또는 null}` |
| `POST /chat/rooms/direct` | `{userId: long}` | `200 Room` · 그 사용자와의 기존 방을 반환하거나 최초에 생성 |
| `GET /chat/rooms/global` | 없음 | `200 Room` · 학교 공용 방 |
| `POST /chat/rooms/groups` | `{title: String, memberIds?: long[]}` | `201 Room` · 소유자 포함 최대 100명 |
| `POST /chat/ai-folders` | `{title: String}` | `201 AiFolder` · 사용자 소유 AI 폴더 생성 |
| `GET /chat/ai-folders` | 쿼리 `beforeId?: long, limit?: int` | `200 {folders: AiFolder[], nextBeforeId: long 또는 null}` · 내 폴더 목록 |
| `POST /chat/ai-folders/{folderId}/sessions` | `{title?: String}` | `201 Room` · 해당 폴더에 독립된 AI 채팅 세션 생성 |
| `GET /chat/ai-folders/{folderId}/sessions` | 쿼리 `beforeId?: long, limit?: int` | `200 {rooms: Room[], nextBeforeId: long 또는 null}` · 해당 폴더의 채팅 세션 목록 |
| `POST /chat/rooms/ai` | `{title?: String}` | `201 Room` · 기본 폴더에서 세션 생성 |
| `GET /chat/rooms/{roomId}/members` | 쿼리 `afterUserId?: long, limit?: int` | `200 {members: Member[], nextAfterUserId: long 또는 null}` · 전체 방에는 멤버 목록 없음 |
| `PUT /chat/rooms/{roomId}/members/{userId}` | 없음 | `204` · 그룹 소유자가 멤버 추가 |
| `DELETE /chat/rooms/{roomId}/members/{userId}` | 없음 | `204` · 그룹 소유자가 멤버 제거 |
| `GET /chat/rooms/{roomId}/messages` | 쿼리 `beforeId?: long, afterId?: long, limit?: int` | `200 {messages: Message[], nextBeforeId: long 또는 null, nextAfterId: long 또는 null}` |
| `POST /chat/rooms/{roomId}/messages` | `{content: String}` | `201 Message` · 개인·전체·그룹 방에 메시지 전송 |
| `POST /chat/rooms/{roomId}/ai-turns` | `{content: String, allowExternalProcessing: true}` | `201 {userMessage: Message, assistantMessage: Message}` |

### AI 폴더와 채팅 세션

1. `POST /chat/ai-folders`에 `{"title":"학교 과제"}`를 보내 폴더의 `id`를 받습니다.
2. `POST /chat/ai-folders/{folderId}/sessions`에 `{"title":"데이터베이스 질문"}`을 보내 실제 채팅 세션의 `id`를 받습니다. 같은 폴더에서 별도 주제로 새 세션을 여러 개 만들 수 있습니다.
3. 메시지 조회나 AI 질문에는 **세션의 `id`**를 `/chat/rooms/{roomId}/...`에 넣습니다. 세션마다 메시지와 AI 문맥을 따로 저장합니다.

다른 사용자의 폴더나 세션에는 접근할 수 없습니다. 기존 AI 채팅은 사용자별 기본 폴더로 옮겨지며 채팅 세션 ID와 메시지 ID는 유지합니다.

### 서브 백엔드에서 AI 질문 보내기

AI 질문을 보내는 `POST /chat/rooms/{roomId}/ai-turns`는 사용자 세션과 `chat.send` scope를 가진 서비스 토큰을 함께 받습니다. [서비스 계정 발급](#registration) 요청의 `scopes`에 `chat.send`를 넣으세요. 기존 계정에 추가할 때는 현재 scope 목록을 유지하고 `chat.send`를 더해서 [scope 변경 API](#operations)에 보냅니다.

서브 백엔드 서버에서 사용자의 로그인 Bearer를 전달하고, 서버의 `SBE_SERVICE_TOKEN` 값을 `X-SBE-Service-Token`에 붙입니다. 서비스 토큰은 서버 환경에 보관하세요.

```java
// core의 baseUrl 예시: https://core.example.edu/api/sbe
var saved = core.post()
        .uri("/chat/rooms/{roomId}/ai-turns", roomId)
        .headers(headers -> headers.setBearerAuth(userAccessToken))
        .header("X-SBE-Service-Token", serviceToken)
        .contentType(org.springframework.http.MediaType.APPLICATION_JSON)
        .body(java.util.Map.of("content", text, "allowExternalProcessing", true))
        .retrieve()
        .body(AiTurn.class);
```

서비스 토큰이 빠지면 `401 SERVICE_TOKEN_REQUIRED`, 형식이 잘못됐거나 활성 자격 증명으로 확인되지 않으면 `401 SERVICE_TOKEN_INVALID`, 활성 계정에 `chat.send` scope가 없으면 `403 SERVICE_SCOPE_REQUIRED`를 반환합니다. AI 답변을 저장할 때도 요청한 서비스의 토큰과 scope를 다시 확인합니다. 개인·전체·그룹 메시지를 보내거나 방을 만들고 조회할 때는 사용자 세션을 사용합니다.

### 타입과 커서

- `Room` = `{id: long, kind: String, title: String, ownerId: long 또는 null, createdAtUnixSeconds: long, aiFolderId: long 또는 null}`. 종류는 `DIRECT`, `GLOBAL`, `GROUP`, `AI`다. `aiFolderId`는 AI 세션에 해당한다.
- `AiFolder` = `{id: long, title: String, createdAtUnixSeconds: long}`. 폴더와 세션 제목은 최대 100자다.
- `Member` = `{userId: long, owner: boolean}`. 멤버를 제거하면 해당 사용자는 더 이상 방에 접근할 수 없다.
- `Message` = `{id: long, roomId: long, senderUserId: long 또는 null, author: String, content: String, createdAtUnixSeconds: long}`. 본문은 1~4,000자이며 `author`는 `USER` 또는 `ASSISTANT`다. AI 답변의 `senderUserId`는 `null`이다.
- 처음에는 커서 없이 최근 메시지를 조회한다. 이전 기록은 `nextBeforeId`를 `beforeId`로, 새 메시지는 `nextAfterId`를 `afterId`로 보내 가져온다. 빈 방에서 새 메시지를 기다릴 때는 `afterId=0`을 사용한다. 두 커서는 요청에서 함께 사용할 수 없다. 각 페이지의 메시지는 오래된 것부터 반환한다. 페이지 크기는 1~50개이며 기본값은 20개다.

### 서비스의 위임 AI 세션과 응답 생성

공통 Starter의 `CoreAiClient`를 사용하거나 아래 경로에 `/api/sbe`를 붙여 호출합니다. 서비스 계정 토큰은 `Authorization: Bearer <serviceToken>`, 사용자 위임 토큰은 `X-SBE-Delegation-Token: Bearer <delegationToken>`, 학급 ID 없이 발급받은 위임의 범위는 `X-SBE-Delegation-Scope`에 넣습니다. 서비스와 사용자별로 세션을 관리하므로 서로 다른 서비스 또는 사용자가 같은 외부 ID를 사용할 수 있습니다.

| 메서드·경로 | 입력 | 성공 응답 |
| --- | --- | --- |
| `GET /service-account/ai/sessions` | 쿼리 `beforeId?`, `limit?` | `200 {sessions, nextBeforeId}`. 외부 ID 역순 |
| `POST /service-account/ai/sessions/{externalId}` | JSON `{collectionTitle, title}` | `200 {id, roomId, aiFolderId, title, createdAtUnixSeconds}`. `id`는 외부 ID이고, 같은 세션을 다시 열면 같은 `roomId` 반환 |
| `GET /service-account/ai/sessions/{externalId}/messages` | 쿼리 `beforeId?`, `afterId?`, `limit?` | `200 {messages, nextBeforeId, nextAfterId}`. 메시지 `roomId`는 코어 방 ID |
| `POST /service-account/ai/sessions/{externalId}/ai-turns` | JSON `{content, allowExternalProcessing, context?, instructions?}` | `201 {userMessage, assistantMessage}`. 문맥과 추가 지시는 제공자에게만 전달 |
| `POST /service-account/ai/completions` | JSON `{prompt, instructions?, allowExternalProcessing}` | `200 {content}`. 채팅방이나 메시지 생성 없이 답변 생성 |

두 AI 생성 API에는 `chat.send` 서비스 권한과 `core.chat.ai.use` 사용자 권한, 명시적인 `allowExternalProcessing: true`가 필요합니다. 두 API는 같은 AI 일일 한도를 사용합니다. 채팅 요청의 `context`는 마지막 질문 뒤에 붙으며 구분 문자열이 필요하면 직접 포함합니다. 최대 크기는 UTF-8 기준 문맥 96 KiB, 지시 8 KiB, 단일 생성 입력 410 KiB입니다. 추가 지시는 코어의 안전과 개인정보 지침이 허용하는 범위에서 적용됩니다.

### AI 제공자 설정

Java 게이트웨이가 실행되는 SBackEnd 루트의 `.env`에 `SBE_AI_CHAT_ENABLED=true`와 운영 계정의 키를 넣는다. `OPENAI_API_KEY`와 `ANTHROPIC_API_KEY`(또는 `CLAUDE_API_KEY`) 중 파일에서 먼저 선언된 유효한 키를 사용한다. 프로세스 환경에 같은 이름의 키가 있으면 그 값으로 읽는다. 파일에서 고를 수 없으면 환경변수만 `OPENAI_API_KEY` → `ANTHROPIC_API_KEY` → `CLAUDE_API_KEY` 순으로 읽는다. 모델을 지정하려면 `OPENAI_MODEL` 또는 `ANTHROPIC_MODEL`을 설정한다. 파일을 바꾸면 Java 게이트웨이를 재시작한다.

관리자는 테스트 계정이나 승인된 사용자 역할에 기존 권한 관리 API로 `core.chat.ai.use`를 부여한다. AI가 꺼져 있거나 키가 없으면 `503 AI_CHAT_UNAVAILABLE`을 반환한다. 요청을 시작하면 UTC 하루 기준 사용자당 20회와 서버 전체 500회 한도에서 각각 1회를 사용한다. 제공자가 실패하면 채팅 기록을 저장하지 않고 같은 요청을 다른 제공자에게 보내지 않는다.

앞선 AI 대화 최대 12개와 이번 질문만 선택된 제공자에게 보낸다. UI에서는 제공자 전송을 안내하고 확인을 받은 뒤 `allowExternalProcessing: true`를 보낸다. 학생이 쓰도록 열기 전에 학교의 개인정보 처리 기준과 해당 제공자의 미성년자 서비스 기준을 확인한다. [OpenAI 미성년자 API 지침](https://developers.openai.com/api/docs/guides/safety-checks/under-18-api-guidance) · [Anthropic 아동 안전 정책](https://www.anthropic.com/policy)

<a id="communications"></a>

## 알림함과 공지

`GET /api/sbe/student/index.html`에서 학교 계정으로 로그인하면 알림함, 확인할 공지, 다가오는 일정·신청 마감, 내 신청 상태를 볼 수 있습니다.

알림 6개를 요청해 다음 페이지가 없으면 이 목록에서 안 읽은 수를 계산합니다. 다음 페이지가 있으면 첫 목록을 먼저 보여 주고 전체 개수를 별도로 조회합니다. 목록만 실패해도 전체 개수와 다른 카드는 각각 표시합니다. 세션이 만료되면 화면과 진행 중인 요청을 정리합니다.

알림 등록은 서비스 계정 Bearer 토큰으로 호출합니다. 발신 서비스는 코어가 토큰에서 확인합니다. 서버가 등록한 알림 유형과 수신 범위를 검사하며, 사용자의 알림 수신 설정도 따릅니다. 서비스별로 같은 멱등 키와 같은 내용을 재전송하면 기존 알림 ID를 반환합니다. 알림함은 본인 세션으로 읽고 수정합니다.

| 메서드·경로 | 입력 | 응답 |
| --- | --- | --- |
| `POST /service-account/notifications` | 서비스 `notifications.send`, `{recipientUserId: long, typeCode: String, resourceId: String, idempotencyKey: String}` | `200 {id: long}` |
| `GET /me/notifications` | 쿼리 `beforeId?: long, limit?: int, unread?: boolean` | `200 {items: Notification[], nextBeforeId?: long}` |
| `GET /me/notifications/unread-count` | 없음 | `200 {count: long}` |
| `PUT /me/notifications/{id}/read` | 없음 | `204` |
| `GET /admin/services/{serviceId}/notification-types` | `core.services.manage` | `200 {items: NotificationType[]}` |
| `PUT /admin/services/{serviceId}/notification-types/{typeCode}` | `core.services.manage`, `{expectedRevision: long, label: String, active: boolean, recipients: String}` | `200 NotificationType` |

`Notification`은 `id`, `serviceId`, `typeCode`, `resourceId`, `label`, `createdAtUnixSeconds`, `readAtUnixSeconds?`를 담습니다. `NotificationType`은 `typeCode`, `label`, `recipients`, `active`, `revision`을 담습니다. 최초 유형 생성의 `expectedRevision`은 `0`을 사용합니다. `label`은 관리자가 등록한 문구입니다. `recipients`는 `ACTIVE_USERS`(활성 계정) 또는 `SCOPED_STUDENTS`(서비스에 승인된 학급의 재학생)를 사용합니다. SOJ의 채점 완료 연동을 켜려면 서비스 계정에 `notifications.send`를 부여하고 `submission.graded` 유형을 추가한 뒤 SOJ에 `SOJ_NOTIFICATIONS_ENABLED=true`를 설정합니다.

공지 관리에는 `core.announcements.manage` 권한이 필요합니다. 기존 관리자에게 새 권한을 적용할 때는 [역할과 직접 권한](#permissions)에서 부여합니다. 읽을 수 있는 사용자 범위는 게시 상태와 현재 학급·동아리 소속으로 판단합니다. 읽음 확인은 공지 리비전에 연결합니다.

| 메서드·경로 | 기능 |
| --- | --- |
| `GET /me/announcements`, `GET /me/announcements/{id}` | 내가 볼 수 있는 게시 공지 목록·상세 |
| `PUT /me/announcements/{id}/acknowledgment` | 본문 `{revision: long}` · 현재 공지 읽음 확인 |
| `POST /admin/announcements`, `PUT /admin/announcements/{id}` | `{title: String, body: String, audience: String, targetId?: long, published: boolean, requiresAcknowledgment: boolean}`로 저장. 수정 시 `expectedRevision: long` 추가 |
| `GET /admin/announcements`, `GET /admin/announcements/{id}` | 게시 전 공지까지 목록·상세 조회 |
| `GET /admin/announcements/{id}/revisions`, `GET /admin/announcements/{id}/acknowledgments` | 관리자가 변경 이력과 읽음 확인 조회 |

`audience`는 `SCHOOL`, `CLASS`, `CLUB` 중 하나입니다. `CLASS`와 `CLUB`에는 대상 ID를 넣습니다. [내부 gRPC 계약](../contract/proto/communications.proto)

<a id="workflows"></a>

## 일정과 신청·승인

일정은 Unix 초로 기간을 지정합니다. 학교 공통 일정, 학급 일정, 개인 일정을 현재 사용자의 접근 범위로 조회합니다. 서비스는 `calendar.write` 범위와 학급 승인이 필요하고, 자기 서비스가 만든 일정만 수정할 수 있습니다. 기존 운영자에게는 담당 업무에 따라 `core.calendar.manage`, `core.applications.manage`, `core.applications.review`를 부여합니다.

| 메서드·경로 | 기능 |
| --- | --- |
| `GET /me/calendar?fromUnixSeconds=…&untilUnixSeconds=…` | 로그인한 사용자의 일정·마감 조회 |
| `GET /admin/calendar/events`, `GET /service-account/calendar/events` | 같은 기간 쿼리로 관리자 전체 일정 또는 서비스에서 관리하는 일정 조회 |
| `POST /admin/calendar/events`, `PUT /admin/calendar/events/{id}` | `core.calendar.manage` 권한으로 일정 생성·수정 |
| `POST /service-account/calendar/events`, `PUT /service-account/calendar/events/{id}` | 서브 백엔드가 자기 범위의 일정 생성·수정 |
| `GET /admin/calendar/events/{id}/revisions`, `GET /service-account/calendar/events/{id}/revisions` | 권한과 소유 서비스에 따른 일정 리비전 목록 |

일정 입력은 `{title: String, description?: String, startAtUnixSeconds: long, endAtUnixSeconds: long, audience: String, classId?: long, userId?: long, cancelled?: boolean}`입니다. `audience`에 따라 `SCHOOL`은 대상 ID를 생략하고 `CLASS`는 `classId`, `USER`는 `userId`를 넣습니다. 수정에는 `expectedRevision: long`을 전달합니다. 목록의 조회 기간은 최대 366일이며 다음 페이지는 `beforeId`로 조회합니다.

서비스 일정 생성에는 선택 필드 `originalEventId: String`을 추가할 수 있습니다. 첫 글자는 영문자 또는 숫자이며, 이후에는 점·밑줄·콜론·하이픈도 쓸 수 있고 전체 128자까지 허용됩니다. 같은 서비스가 같은 원본 ID와 내용으로 다시 요청하면 최초 `201` 응답을 반환합니다. 같은 ID를 다른 내용으로 생성하면 `409 CALENDAR_ORIGINAL_EVENT_CONFLICT`입니다. 이미 생성한 일정은 코어의 일정 ID와 현재 리비전으로 수정합니다.

Java 서브 백엔드는 Starter의 `CoreCalendarClient`에서 `create`, `update`, `list`, `revisions`를 호출할 수 있습니다. 별도 서비스로 연동하려면 `calendar-example`을 코어에 등록하고 서비스 계정에 `calendar.write`를 부여한 뒤 [학급 승인 API](#bridge)로 대상 학급을 승인합니다. [Java 일정 연동 예제](../examples/calendar-service/src/main/java/example/CalendarExample.java)

예제는 SBackEnd에서 `./gradlew -p examples/calendar-service bootJar`로 빌드합니다. 먼저 위의 Starter 저장소를 생성하거나 `-PsbeStarterRepository`를 넘기세요. 서비스 연결 환경 변수를 설정한 상태에서 `java -jar examples/calendar-service/build/libs/calendar-service-example.jar <원본 ID> <학급 ID> <시작 Unix 초> <종료 Unix 초> <제목>`을 실행하면 등록된 일정 ID와 리비전이 출력됩니다.

| 메서드·경로 | 기능 |
| --- | --- |
| `GET /application-workflows`, `POST /application-workflows/{id}/applications` | 신청 가능한 유형 조회, 본인 신청 접수 `{statement: String}` |
| `GET /me/applications`, `GET /me/applications/{id}`, `GET /me/applications/{id}/history` | 내 신청 목록·상세·상태 이력 |
| `PUT /me/applications/{id}/cancel` | 내 대기 신청 취소 `{expectedRevision: long}` |
| `POST /admin/application-workflows`, `GET /admin/application-workflows`, `PUT /admin/application-workflows/{id}`, `GET /admin/application-workflows/{id}/revisions` | `core.applications.manage` 권한으로 신청 유형과 담당 검토자 관리 |
| `GET /admin/application-workflows/assigned`, `GET /admin/application-workflows/{id}/applications`, `PUT /admin/applications/{id}/decision`, `GET /admin/applications/{id}/history` | `core.applications.review` 권한이 있는 담당 검토자가 목록·승인·반려·이력을 처리 |

신청 유형 입력은 `{code: String, title: String, description?: String, classId?: long, opensAtUnixSeconds: long, closesAtUnixSeconds: long, active?: boolean, reviewerIds: long[]}`이며 수정에는 `expectedRevision: long`이 필요합니다. 승인·반려 입력은 `{expectedRevision: long, decision: String, reason?: String}`이며 `decision`은 `APPROVED` 또는 `REJECTED`입니다. 신청은 제출 당시 유형 리비전을 기록합니다. 상태 변경은 현재 리비전으로 충돌을 검사하고 이력을 남깁니다. [내부 gRPC 계약](../contract/proto/workflows.proto)

<a id="extension-plan"></a>

## 서비스 확장 순서와 검증 기준

코어는 계정·권한·위임·학적·알림·일정·작업·운영 API를 관리합니다. 새 서비스는 [서비스 등록](HowToContain.md), 관리자의 권한·대상 승인, 자체 배포를 거쳐 공용 API를 사용합니다. 업무 데이터와 마이그레이션은 각 서비스가 관리합니다. 교시 편성은 시간표 서비스가 맡고, [학생 홈](#communications)은 기존 API를 조합합니다.

아래는 단계별 완료 기준입니다. 실제 배포와 운영 데이터 검증은 별도로 기록합니다.

| 순서 | 구현과 확인 방법 |
| --- | --- |
| 1. 독립 빌드·CI | 코어는 Rust `fmt`·`clippy`·`test`와 Java·Starter 테스트를 실행합니다. 고정 버전 Starter를 변경 이력과 함께 배포합니다. SOJ·SLBE는 각 저장소의 Gradle과 격리 PostgreSQL로 테스트합니다. 각 PR에서 해당 서비스의 OpenAPI를 생성해 호환성과 의존성을 검사합니다. |
| 2. 공용 계약 | 두 서비스가 [위임·학적 조회](#bridge)를 사용하고, 토큰을 바꾸거나 권한을 회수하면 접근이 거부되는지 확인합니다. 기존 시간표 응답과 [감사 마스킹](#audit)을 대조합니다. 실제 HTTP → gRPC → PostgreSQL 경로에서 로그인·세션 및 일괄 배정 실패 시 일부 변경만 남지 않는지 확인합니다. |
| 3. 배포·복구 | 앱 이미지와 전체 Compose, 예제 환경 변수, 이식 가능한 JDK 탐색과 첫 로그인·서비스 등록 절차를 새 환경에서 검증합니다. 헬스·지표·로그와 백업 복원을 확인합니다. SOJ는 제출 제한을 적용하고 실제 DMOJ 워커로 제출부터 판정 조회까지 실행한 뒤, 재시도해도 제출자에게만 [알림](#communications) 한 건이 도착하는지 확인합니다. |
| 4. 서비스별 확장 | 코어는 MFA·감사 내보내기·알림 전달 채널을 추가합니다. SLBE는 기존 NEIS 연동을 바탕으로 학교 검색·알레르기 필터·급식 알림을 검증합니다. SOJ는 태그·난이도·통계·대회·점수판·체커를 관리하며 추천은 대회와 독립적으로 진행합니다. |

**SOJ 추천 검증** — `GET /api/soj/problems/recommendations?limit=10`은 SOJ가 `oj.self` 위임으로 학생 본인을 확인하고, 열람 가능한 게시 문제 중 아직 맞히지 못한 문제를 고릅니다. SOJ가 로지스틱 회귀 모델을 학습·배포합니다. 문제 난이도·태그와 당시 본인의 풀이 이력으로 첫 시도 정답 확률을 추정하고 목표 구간에 가까운 후보를 우선합니다. 제출 소스나 다른 학생의 이력은 특징과 응답에서 제외합니다.

모델과 난이도·태그 기반 기본 추천을 같은 시간순 평가 구간에서 비교합니다. 미래 판정이 섞이지 않는지, 확률 구간별 실제 정답률과 추천 순위가 어떤지 확인합니다. 이력 부족·모델 로드 실패 시 기본 추천으로 전환하고 응답에서 추천 방식과 모델 적용 여부를 구분합니다. 합성 데이터만 사용했다면 실데이터 성능은 미검증으로 표시합니다.

<a id="integration"></a>

### 로컬 통합 실행과 성능 비교

Git 체크아웃 `SBackEnd/`, `SLBE/`, `SOJ/`를 같은 상위 폴더에 둡니다. JDK 25.0.5 이상인 25 계열로 `JAVA_HOME`을 설정하고 Python 3.10 이상, curl, Docker Compose의 `--wait`와 BuildKit을 준비합니다. 첫 빌드는 인터넷 연결이 필요합니다. `SBackEnd/`에서 아래 명령 하나로 [통합 Compose](../compose.integration.yaml)를 실행합니다.

```bash
python3 scripts/integration/stack.py judge
```

- `core`는 Core Java·Rust와 PostgreSQL만으로 로그인, 학생 홈, 위임 및 권한 회수를 확인합니다. 다른 저장소가 필요 없습니다.
- `mock`은 SLBE·SOJ까지 구동하고 모의 워커가 정해진 결과를 보냅니다. 제출 코드는 실행하지 않습니다.
- `judge`는 SOJ의 DMOJ 이미지로 고정된 Python 덧셈 예제 두 케이스를 채점합니다. 같은 키로 재전송해도 제출자 알림이 한 건이고 비교 계정은 0건인지 확인합니다. 모든 모드에서 검증용 컨테이너가 절차를 실행합니다.

[실행 스크립트](../scripts/integration/stack.py)가 저장소별 소스를 임시 경로에 복사하고 Java JAR을 빌드합니다. 두 서비스에 [Starter v0.3.0](https://github.com/GBSW-System/SubBackEndStarter/releases/tag/v0.3.0)의 고정 SHA-256과 일치하는 ZIP을 사용하며 내장 JAR도 대조합니다. 이미 받은 ZIP은 `--starter 경로`로 지정합니다. `--offline`은 Gradle 캐시에만 적용됩니다.

기존 `.env`와 운영 DB는 사용하지 않습니다. 임시 PostgreSQL 18.7에 앱별 DB와 역할을 만들고 SQLx 26 이상, 관리자 첫 로그인과 DB 준비 응답을 확인합니다. 재학생 두 명과 서비스 계정을 발급한 뒤 SLBE 테이블, SOJ Flyway 10 이상, 사용자 위임을 거친 학교 등록과 문제 게시를 확인합니다. 급식 응답은 모의 NEIS가 제공합니다.

**API 직접 확인**은 `python3 scripts/integration/stack.py mock --inspect`로 실행합니다. 완료 후 출력되는 `env SBE_LAB=… docker compose … exec -T probe python probe.py inspect` 명령 전체를 다른 터미널에 붙여 넣으면 DB 준비 상태, 알림 수, SOJ 상태와 예시 급식이 나옵니다. 원래 터미널에서 Enter를 누르면 해당 실행의 컨테이너와 볼륨을 제거합니다. 기본 실행은 자동으로 정리합니다.

**사용 범위**는 합성 데이터와 정해진 예제를 사용하는 개발 검증입니다. 앱들이 컨테이너 안의 루프백을 공유하고 호스트에 포트를 열지 않습니다. 외부 배포용 TLS, 서비스 간 네트워크 분리, 임의 제출 코드의 격리는 별도로 검증해야 합니다.

#### 같은 부하로 비교하기

```bash
python3 scripts/integration/stack.py judge --samples 200 --submissions 20 --baseline
python3 scripts/integration/stack.py judge --samples 200 --submissions 20
```

기준 실행은 로컬 Git에 있는 Core `78b7989`, SLBE `380bef6`, SOJ `30aaef7`(Flyway 9)을 사용합니다. 다음 실행은 각 저장소의 저장된 현재 파일을 사용합니다. 체크아웃은 변경하지 않습니다. 변경 후 같은 명령을 순서대로 다시 실행해 JSON 결과를 비교합니다.

| 지표 | 측정 범위 |
| --- | --- |
| HTTP `p95_ms`, `error_rate` | 각 경로 동시 4건, 예열 20건 후 지정 횟수. 성공 요청의 95백분위와 전체 요청 중 실패 비율입니다. 추천은 공개 문제 1개와 이력이 없는 학생 기준입니다. |
| 학생 홈 | Node가 게이트웨이의 실제 `home.js`를 실행합니다. 발급된 세션을 넣고 10회 예열 후 한 화면씩 카드 완료까지 측정합니다. 로그인과 브라우저 렌더링은 제외합니다. 제출 7건 이상이면 여러 페이지의 알림도 측정합니다. |
| `calls_per_unit` | 앱별 `pg_stat_statements` 호출 수 차이를 요청 또는 화면 수로 나눕니다. 감사 기록을 포함하며 트랜잭션 제어, 알려진 백그라운드 폴링과 트리거 내부 SQL은 제외합니다. 잔여 백그라운드 호출이 섞일 수 있습니다. `neis`는 식단 요청만 셉니다. 주말 빈 결과는 해당 테스트 행의 만료 시각을 3분 앞당겨 두 번째 요청을 보냅니다. |
| 채점 | 동일 문제를 한 건씩 제출합니다. 최초 제출 HTTP 시간, DB의 `submitted_at → started_at` 대기 시간, `started_at → finished_at` 처리 시간을 분리합니다. 알림 대기는 처리 시간에서 제외합니다. `--submissions`는 실제 워커에서 1~30건을 지원합니다. |

학생 홈의 독립 실패와 세션 종료 동작은 Node 22 이상에서 `node --test scripts/test_student_home.cjs`로 확인합니다.

#### 로컬 합성 데이터 측정 예시

위 명령으로 ARM64 Docker에서 측정한 한 쌍의 결과입니다. 두 실행 모두 측정한 요청과 화면의 오류율은 0%였습니다. 시간은 p95 밀리초이며 SQL은 한 요청 또는 한 화면당 횟수입니다.

| 경로 | 기준 → 변경 후 시간 | 기준 → 변경 후 SQL |
| --- | ---: | ---: |
| 학생 본인 위임 | 8.05 → 6.22 | 5 → 3 |
| 급식 관리 위임 | 4.05 → 3.70 | 8 → 6 |
| 주간 학급 배정 위임 | 2.93 → 3.03 | 7 → 5 |
| 학생 홈 알림 1건 | 4.93 → 4.15 | 26 → 22 |
| 학생 홈 알림 20건 | 4.97 → 5.92 | 26 → 26 |
| 캐시된 급식 | 2.48 → 2.51 | 1 → 1 |
| 추천 후보 1개 | 9.14 → 11.81 | Core 5 → 3, SOJ 3 → 3 |

첫 급식은 두 버전 모두 SQL 15회, 모의 NEIS 1회였고 캐시 적중 시 NEIS 호출은 없었습니다. 주말 빈 결과를 3분 간격으로 두 번 조회한 경우 NEIS 호출은 2회에서 1회로 줄었습니다. 여러 페이지의 알림은 첫 목록을 받은 뒤 총계를 요청하므로 최초 완료 시간이 늘 수 있습니다. 추천과 주간 배정의 지연 시간은 실행마다 변동했습니다.

실제 DMOJ에서 각 20건 모두 AC였고 제출별 알림은 제출자 1건, 비교 계정 0건이었습니다. 제출 HTTP는 7.38 → 7.64ms, 큐 대기는 407.96 → 2.80ms, 채점 처리는 137.12 → 124.56ms였습니다. 이 수치는 단일 워커 순차 제출 기준입니다. 워커 로그에 `seccomp_rule_add` 경고가 남아 있어 임의 코드 격리 여부는 확인되지 않았습니다.

<a id="grpc"></a>

## 부록 · 코어 내부 gRPC 계약

일반 서브 백엔드의 호출 경로는 Java → REST 게이트웨이입니다. 아래 표는 게이트웨이와 Rust 사이의 **protobuf 원본 타입**입니다. 게이트웨이의 Java 코드를 개발할 때는 `int64` → `long`, `int32` → `int`, `string` → `String`, `bool` → `boolean`으로 읽습니다. 생성된 메시지는 `get…()`, 명시적 optional 필드는 `has…()`, repeated 필드는 `get…List()`를 제공합니다.

Rust 기본 수신 주소는 `127.0.0.1:50051`입니다. 아래 업무 서비스에는 게이트웨이 메타데이터 `x-sbe-gateway-token: string`이 필요합니다. 사용자·서비스 인증이 필요한 업무는 `authorization: Bearer <token>`도 받습니다. Java는 `x-request-id: string`을 전달합니다. 업무 권한과 JSON 내용은 각 REST 절에 설명된 것과 같습니다.

메서드 경로는 `/<패키지>.<서비스>/<메서드>`입니다. 예를 들어 목록 조회는 `/sbe.directory.v1.AccountDirectory/ListServicePermissions`입니다. 요청·응답 타입을 선택하면 같은 패키지의 필드 표로 이동합니다.

protobuf 표기에서 `?`는 명시적으로 생략 가능한 필드, `T[]`는 repeated, `oneof`는 선택 그룹입니다. proto3 스칼라를 생략하면 타입의 기본값이 전달됩니다. 핸들러가 별도로 요구하는 ID·리비전·토큰은 업무 계약에 맞춰 채워야 합니다. `*_json: string`에는 JSON을 직렬화한 문자열을 넣습니다. [원본 .proto 목록](../contract/proto)

| 내부 서비스 | REST 설명 |
| --- | --- |
| [sbe.security.v1.Authentication](#grpc-authentication) | [대응 기능](#identity) |
| [sbe.security.v1.AccessAdministration](#grpc-accessadministration) | [대응 기능](#identity) |
| [sbe.directory.v1.AccountDirectory](#grpc-accountdirectory) | [대응 기능](#identity) |
| [sbe.services.v1.SchoolServices](#grpc-schoolservices) | [대응 기능](#services) |
| [sbe.registry.v1.ServiceRegistry](#grpc-serviceregistry) | [대응 기능](#services) |
| [sbe.ports.v1.ServicePorts](#grpc-serviceports) | [대응 기능](#services) |
| [sbe.academics.v1.Academics](#grpc-academics) | [대응 기능](#academics) |
| [sbe.school.v1.AcademicDirectory](#grpc-academicdirectory) | [대응 기능](#academics) |
| [sbe.bridge.v1.SchoolBridge](#grpc-schoolbridge) | [대응 기능](#bridge) |
| [sbe.ops.v1.Operations](#grpc-operations) | [대응 기능](#operations) |
| [sbe.execution.v1.EventExecution](#grpc-eventexecution) | [대응 기능](#events) |
| [sbe.chat.v1.Chat](../contract/proto/chat.proto) | [대응 기능](#chat) |
| [sbe.communications.v1.Communications](../contract/proto/communications.proto) | [알림함과 공지](#communications) |
| [sbe.workflows.v1.Workflows](../contract/proto/workflows.proto) | [일정과 신청·승인](#workflows) |
| [sbe.apidoc.v1.ApiDocHistory](../contract/proto/apidoc_history.proto) | [Swagger 명세 상태와 이력](#api-docs) |
| [grpc.health.v1.Health](#grpc-health) | 코어 준비 상태와 상태 변화 구독 |

<a id="pb-google-protobuf-empty"></a>

`google.protobuf.Empty`는 입력 또는 반환 필드가 없는 메시지입니다.

<a id="grpc-authentication"></a>

### sbe.security.v1.Authentication

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `Login` | [`LoginRequest`](#pb-sbe-security-v1-loginrequest) | [`LoginResponse`](#pb-sbe-security-v1-loginresponse) | 로그인 및 세션 발급 |
| `Logout` | [`LogoutRequest`](#pb-sbe-security-v1-logoutrequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 호출 세션 폐기 |

<a id="grpc-accessadministration"></a>

### sbe.security.v1.AccessAdministration

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `SetUserRole` | [`SetUserRoleRequest`](#pb-sbe-security-v1-setuserrolerequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 사용자 역할 부여·회수 |
| `SetUserPermission` | [`SetUserPermissionRequest`](#pb-sbe-security-v1-setuserpermissionrequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 사용자 권한 ALLOW·DENY·재정의 해제 |
| `ListAccessAudit` | [`ListAccessAuditRequest`](#pb-sbe-security-v1-listaccessauditrequest) | [`ListAccessAuditResponse`](#pb-sbe-security-v1-listaccessauditresponse) | 권한 변경 감사 이력 조회 |

**sbe.security.v1 메시지 필드** · [계약 파일](../contract/proto/security.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-security-v1-loginrequest"></a>`LoginRequest` | `login_id: string`, `password: string` |
| <a id="pb-sbe-security-v1-loginresponse"></a>`LoginResponse` | `access_token: string`, `expires_at_unix_seconds: int64` |
| <a id="pb-sbe-security-v1-logoutrequest"></a>`LogoutRequest` | 필드 없음 |
| <a id="pb-sbe-security-v1-setuserrolerequest"></a>`SetUserRoleRequest` | `user_id: int64`, `role_id: int64`, `assigned?: bool`, `expires_at_unix_seconds?: int64` |
| <a id="pb-sbe-security-v1-setuserpermissionrequest"></a>`SetUserPermissionRequest` | `user_id: int64`, `permission_id: int64`, `effect: PermissionOverride`, `expires_at_unix_seconds?: int64` |
| <a id="pb-sbe-security-v1-listaccessauditrequest"></a>`ListAccessAuditRequest` | `before_id?: int64`, `user_id?: int64` |
| <a id="pb-sbe-security-v1-accessauditentry"></a>`AccessAuditEntry` | `id: int64`, `actor_user_id: int64`, `user_id: int64`, `action: string`, `resource_type: string`, `resource_id: int64`, `request_id: string`, `occurred_at_unix_seconds: int64` |
| <a id="pb-sbe-security-v1-listaccessauditresponse"></a>`ListAccessAuditResponse` | `entries: AccessAuditEntry[]`, `next_before_id?: int64` |
| <a id="pb-sbe-security-v1-permissionoverride"></a>`PermissionOverride` | `PERMISSION_OVERRIDE_UNSPECIFIED=0`, `PERMISSION_OVERRIDE_ALLOW=1`, `PERMISSION_OVERRIDE_DENY=2`, `PERMISSION_OVERRIDE_CLEAR=3` |

<a id="grpc-accountdirectory"></a>

### sbe.directory.v1.AccountDirectory

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `IssueTicket` | [`IssueTicketRequest`](#pb-sbe-directory-v1-issueticketrequest) | [`IssuedTicket`](#pb-sbe-directory-v1-issuedticket) | 초대·재설정 티켓 발급 |
| `RedeemTicket` | [`RedeemTicketRequest`](#pb-sbe-directory-v1-redeemticketrequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 티켓 사용 및 비밀번호 설정 |
| `RequestPasswordReset` | [`ResetRequest`](#pb-sbe-directory-v1-resetrequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 비밀번호 재설정 요청 접수 |
| `DismissResetRequest` | [`UserTarget`](#pb-sbe-directory-v1-usertarget) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 검토한 비밀번호 재설정 요청 반려 |
| `ListResetRequests` | [`PageRequest`](#pb-sbe-directory-v1-pagerequest) | [`UserPage`](#pb-sbe-directory-v1-userpage) | 재설정 요청 목록 조회 |
| `ChangePassword` | [`PasswordChange`](#pb-sbe-directory-v1-passwordchange) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 본인 비밀번호 변경 |
| `GetUser` | [`UserTarget`](#pb-sbe-directory-v1-usertarget) | [`UserSummary`](#pb-sbe-directory-v1-usersummary) | 사용자 요약 조회 |
| `ListUsers` | [`PageRequest`](#pb-sbe-directory-v1-pagerequest) | [`UserPage`](#pb-sbe-directory-v1-userpage) | 사용자 목록 조회 |
| `UpdateUser` | [`UserChange`](#pb-sbe-directory-v1-userchange) | [`UserSummary`](#pb-sbe-directory-v1-usersummary) | 사용자 필드 변경 |
| `ListSessions` | [`SessionPageRequest`](#pb-sbe-directory-v1-sessionpagerequest) | [`SessionPage`](#pb-sbe-directory-v1-sessionpage) | 사용자의 활성 세션 목록 |
| `RevokeSessions` | [`RevokeRequest`](#pb-sbe-directory-v1-revokerequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 선택한 세션 또는 대상 사용자의 세션 폐기 |
| `GetPreferences` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`Preferences`](#pb-sbe-directory-v1-preferences) | 본인 설정 조회 |
| `UpdatePreferences` | [`PreferenceChange`](#pb-sbe-directory-v1-preferencechange) | [`Preferences`](#pb-sbe-directory-v1-preferences) | 본인 설정 변경 |
| `GetPrivateProfile` | [`UserTarget`](#pb-sbe-directory-v1-usertarget) | [`PrivateProfile`](#pb-sbe-directory-v1-privateprofile) | 본인·지정 사용자 개인정보 조회 |
| `UpdatePrivateProfile` | [`PrivateChange`](#pb-sbe-directory-v1-privatechange) | [`PrivateProfile`](#pb-sbe-directory-v1-privateprofile) | 본인·지정 사용자 개인정보 변경 |
| `ListCatalog` | [`CatalogQuery`](#pb-sbe-directory-v1-catalogquery) | [`CatalogPage`](#pb-sbe-directory-v1-catalogpage) | 역할·권한 카탈로그 목록 |
| `ListServicePermissions` | [`ServicePermissionsQuery`](#pb-sbe-directory-v1-servicepermissionsquery) | [`CatalogPage`](#pb-sbe-directory-v1-catalogpage) | 지정 서비스에 등록된 권한 목록 |
| `GetCatalog` | [`CatalogTarget`](#pb-sbe-directory-v1-catalogtarget) | [`CatalogEntry`](#pb-sbe-directory-v1-catalogentry) | 역할·권한 항목 상세 |
| `SaveCatalog` | [`CatalogChange`](#pb-sbe-directory-v1-catalogchange) | [`CatalogEntry`](#pb-sbe-directory-v1-catalogentry) | 역할·권한 항목 생성·수정 |
| `BindRolePermission` | [`RoleBinding`](#pb-sbe-directory-v1-rolebinding) | [`CatalogEntry`](#pb-sbe-directory-v1-catalogentry) | 역할과 권한 연결·해제 |
| `ListRolePermissions` | [`RolePageRequest`](#pb-sbe-directory-v1-rolepagerequest) | [`CatalogPage`](#pb-sbe-directory-v1-catalogpage) | 역할에 연결된 권한 목록 |
| `EffectivePermissions` | [`UserPageRequest`](#pb-sbe-directory-v1-userpagerequest) | [`EffectivePage`](#pb-sbe-directory-v1-effectivepage) | 사용자의 권한별 판정과 출처 조회 |
| `UserHistory` | [`UserPageRequest`](#pb-sbe-directory-v1-userpagerequest) | [`HistoryPage`](#pb-sbe-directory-v1-historypage) | 사용자 변경 이력 조회 |
| `CreateBootstrapAccount` | [`BootstrapAccountRequest`](#pb-sbe-directory-v1-bootstrapaccountrequest) | [`BootstrapAccountResult`](#pb-sbe-directory-v1-bootstrapaccountresult) | 최초 관리자 생성(누적 2회 한도). 로컬 확인은 게이트웨이가 담당 |

**sbe.directory.v1 메시지 필드** · [계약 파일](../contract/proto/account_directory.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-directory-v1-issueticketrequest"></a>`IssueTicketRequest` | `user_id: int64`, `purpose: TicketPurpose`, `login_id?: string` |
| <a id="pb-sbe-directory-v1-issuedticket"></a>`IssuedTicket` | `token: string`, `expires_at: int64` |
| <a id="pb-sbe-directory-v1-redeemticketrequest"></a>`RedeemTicketRequest` | `token: string`, `purpose: TicketPurpose`, `new_password: string` |
| <a id="pb-sbe-directory-v1-resetrequest"></a>`ResetRequest` | `login_id: string` |
| <a id="pb-sbe-directory-v1-passwordchange"></a>`PasswordChange` | `current_password: string`, `new_password: string` |
| <a id="pb-sbe-directory-v1-usertarget"></a>`UserTarget` | `user_id?: int64` |
| <a id="pb-sbe-directory-v1-pagerequest"></a>`PageRequest` | `after_id?: int64`, `query?: string` |
| <a id="pb-sbe-directory-v1-userpagerequest"></a>`UserPageRequest` | `user_id?: int64`, `after_id?: int64` |
| <a id="pb-sbe-directory-v1-userchange"></a>`UserChange` | `user_id: int64`, `expected_revision?: int64`, `name?: string`, `status?: string` |
| <a id="pb-sbe-directory-v1-usersummary"></a>`UserSummary` | `id: int64`, `name: string`, `account_type: string`, `status: string`, `revision: int64` |
| <a id="pb-sbe-directory-v1-userpage"></a>`UserPage` | `items: UserSummary[]`, `next_after_id?: int64` |
| <a id="pb-sbe-directory-v1-sessionpagerequest"></a>`SessionPageRequest` | `after_id?: int64` |
| <a id="pb-sbe-directory-v1-sessionsummary"></a>`SessionSummary` | `id: int64`, `created_at: int64`, `expires_at: int64`, `current: bool` |
| <a id="pb-sbe-directory-v1-sessionpage"></a>`SessionPage` | `items: SessionSummary[]`, `next_after_id?: int64` |
| <a id="pb-sbe-directory-v1-revokerequest"></a>`RevokeRequest` | `user_id?: int64`, `session_id?: int64` |
| <a id="pb-sbe-directory-v1-preferences"></a>`Preferences` | `theme: string`, `language: string`, `timezone: string`, `notifications: bool`, `email_notifications: bool`, `revision: int64` |
| <a id="pb-sbe-directory-v1-preferencechange"></a>`PreferenceChange` | `expected_revision?: int64`, `theme?: string`, `language?: string`, `timezone?: string`, `notifications?: bool`, `email_notifications?: bool` |
| <a id="pb-sbe-directory-v1-privateprofile"></a>`PrivateProfile` | `school_email?: string`, `phone_number?: string`, `birth_date?: string`, `revision: int64` |
| <a id="pb-sbe-directory-v1-privatechange"></a>`PrivateChange` | `user_id?: int64`, `expected_revision?: int64`, `school_email?: string`, `phone_number?: string`, `birth_date?: string` |
| <a id="pb-sbe-directory-v1-catalogquery"></a>`CatalogQuery` | `kind: CatalogKind`, `after_id?: int64` |
| <a id="pb-sbe-directory-v1-servicepermissionsquery"></a>`ServicePermissionsQuery` | `service_id: int64`, `after_id?: int64` |
| <a id="pb-sbe-directory-v1-catalogtarget"></a>`CatalogTarget` | `kind: CatalogKind`, `id: int64` |
| <a id="pb-sbe-directory-v1-catalogchange"></a>`CatalogChange` | `kind: CatalogKind`, `id?: int64`, `expected_revision?: int64`, `code?: string`, `name?: string`, `active?: bool`, `service_id?: int64` |
| <a id="pb-sbe-directory-v1-catalogentry"></a>`CatalogEntry` | `id: int64`, `code: string`, `name: string`, `active: bool`, `system: bool`, `service_id?: int64`, `revision: int64` |
| <a id="pb-sbe-directory-v1-catalogpage"></a>`CatalogPage` | `items: CatalogEntry[]`, `next_after_id?: int64` |
| <a id="pb-sbe-directory-v1-rolebinding"></a>`RoleBinding` | `role_id: int64`, `permission_id: int64`, `expected_revision?: int64`, `assigned?: bool` |
| <a id="pb-sbe-directory-v1-rolepagerequest"></a>`RolePageRequest` | `role_id: int64`, `after_id?: int64` |
| <a id="pb-sbe-directory-v1-effectivepermission"></a>`EffectivePermission` | `id: int64`, `code: string`, `service_id?: int64`, `effect: string`, `source: string`, `expires_at?: int64` |
| <a id="pb-sbe-directory-v1-effectivepage"></a>`EffectivePage` | `items: EffectivePermission[]`, `next_after_id?: int64` |
| <a id="pb-sbe-directory-v1-historyentry"></a>`HistoryEntry` | `id: int64`, `event_type: string`, `actor_user_id?: int64`, `recorded_at: int64` |
| <a id="pb-sbe-directory-v1-historypage"></a>`HistoryPage` | `items: HistoryEntry[]`, `next_after_id?: int64` |
| <a id="pb-sbe-directory-v1-bootstrapaccountrequest"></a>`BootstrapAccountRequest` | `login_id: string`, `password: string`, `name: string`, `account_type: string` |
| <a id="pb-sbe-directory-v1-bootstrapaccountresult"></a>`BootstrapAccountResult` | `user_id: int64`, `remaining_uses: int32` |
| <a id="pb-sbe-directory-v1-ticketpurpose"></a>`TicketPurpose` | `TICKET_PURPOSE_UNSPECIFIED=0`, `TICKET_PURPOSE_INVITE=1`, `TICKET_PURPOSE_RESET=2` |
| <a id="pb-sbe-directory-v1-catalogkind"></a>`CatalogKind` | `CATALOG_KIND_UNSPECIFIED=0`, `CATALOG_KIND_ROLE=1`, `CATALOG_KIND_PERMISSION=2` |

<a id="grpc-schoolservices"></a>

### sbe.services.v1.SchoolServices

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `RegisterService` | [`RegisterServiceRequest`](#pb-sbe-services-v1-registerservicerequest) | [`ServiceInfo`](#pb-sbe-services-v1-serviceinfo) | 서비스 등록 |
| `GetService` | [`ServiceId`](#pb-sbe-services-v1-serviceid) | [`ServiceInfo`](#pb-sbe-services-v1-serviceinfo) | 서비스 상세 조회 |
| `SetServiceStatus` | [`SetServiceStatusRequest`](#pb-sbe-services-v1-setservicestatusrequest) | [`ServiceInfo`](#pb-sbe-services-v1-serviceinfo) | 서비스 활성·비활성 전환 |
| `IssueServiceAccount` | [`IssueServiceAccountRequest`](#pb-sbe-services-v1-issueserviceaccountrequest) | [`IssuedServiceAccount`](#pb-sbe-services-v1-issuedserviceaccount) | 서비스 계정 발급 |
| `RevokeServiceAccount` | [`RevokeServiceAccountRequest`](#pb-sbe-services-v1-revokeserviceaccountrequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 서비스 계정 폐기 |
| `GetOwnConfiguration` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`OwnConfiguration`](#pb-sbe-services-v1-ownconfiguration) | 호출 계정 소속 서비스의 설정 조회 |

**sbe.services.v1 메시지 필드** · [계약 파일](../contract/proto/school_services.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-services-v1-serviceid"></a>`ServiceId` | `id: int64` |
| <a id="pb-sbe-services-v1-registerservicerequest"></a>`RegisterServiceRequest` | `code: string`, `name: string`, `required_service_ids: int64[]` |
| <a id="pb-sbe-services-v1-setservicestatusrequest"></a>`SetServiceStatusRequest` | `id: int64`, `active?: bool`, `expected_revision?: int64` |
| <a id="pb-sbe-services-v1-serviceinfo"></a>`ServiceInfo` | `id: int64`, `code: string`, `name: string`, `status: string`, `revision: int64`, `required_service_ids: int64[]` |
| <a id="pb-sbe-services-v1-issueserviceaccountrequest"></a>`IssueServiceAccountRequest` | `service_id: int64`, `name: string`, `scopes: string[]` |
| <a id="pb-sbe-services-v1-issuedserviceaccount"></a>`IssuedServiceAccount` | `account_id: int64`, `access_token: string` |
| <a id="pb-sbe-services-v1-revokeserviceaccountrequest"></a>`RevokeServiceAccountRequest` | `service_id: int64`, `account_id: int64` |
| <a id="pb-sbe-services-v1-ownconfiguration"></a>`OwnConfiguration` | `service_id: int64`, `configuration_revision: int64`, `configuration_json?: string` |

<a id="grpc-serviceregistry"></a>

### sbe.registry.v1.ServiceRegistry

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `GetServiceConfiguration` | [`GetServiceConfigurationRequest`](#pb-sbe-registry-v1-getserviceconfigurationrequest) | [`GetServiceConfigurationResponse`](#pb-sbe-registry-v1-getserviceconfigurationresponse) | 현재 서비스 설정 조회 |
| `GetServiceConfigurationAtRevision` | [`GetServiceConfigurationAtRevisionRequest`](#pb-sbe-registry-v1-getserviceconfigurationatrevisionrequest) | [`GetServiceConfigurationResponse`](#pb-sbe-registry-v1-getserviceconfigurationresponse) | 과거 리비전 설정 조회 |
| `ListServiceConfigurationRevisions` | [`ListServiceConfigurationRevisionsRequest`](#pb-sbe-registry-v1-listserviceconfigurationrevisionsrequest) | [`ListServiceConfigurationRevisionsResponse`](#pb-sbe-registry-v1-listserviceconfigurationrevisionsresponse) | 설정 리비전 목록 조회 |
| `UpdateServiceConfiguration` | [`UpdateServiceConfigurationRequest`](#pb-sbe-registry-v1-updateserviceconfigurationrequest) | [`UpdateServiceConfigurationResponse`](#pb-sbe-registry-v1-updateserviceconfigurationresponse) | 기대 리비전으로 설정 수정·지우기 |
| `RestoreServiceConfiguration` | [`RestoreServiceConfigurationRequest`](#pb-sbe-registry-v1-restoreserviceconfigurationrequest) | [`RestoreServiceConfigurationResponse`](#pb-sbe-registry-v1-restoreserviceconfigurationresponse) | 과거 설정을 새 리비전으로 복원 |

**sbe.registry.v1 메시지 필드** · [계약 파일](../contract/proto/service_configuration.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-registry-v1-getserviceconfigurationrequest"></a>`GetServiceConfigurationRequest` | `service_id: int64` |
| <a id="pb-sbe-registry-v1-getserviceconfigurationatrevisionrequest"></a>`GetServiceConfigurationAtRevisionRequest` | `service_id: int64`, `revision: int64` |
| <a id="pb-sbe-registry-v1-getserviceconfigurationresponse"></a>`GetServiceConfigurationResponse` | `configuration_json?: string`, `configuration_revision: int64` |
| <a id="pb-sbe-registry-v1-listserviceconfigurationrevisionsrequest"></a>`ListServiceConfigurationRevisionsRequest` | `service_id: int64`, `before_revision?: int64` |
| <a id="pb-sbe-registry-v1-listserviceconfigurationrevisionsresponse"></a>`ListServiceConfigurationRevisionsResponse` | `revisions: int64[]`, `next_before_revision?: int64` |
| <a id="pb-sbe-registry-v1-updateserviceconfigurationrequest"></a>`UpdateServiceConfigurationRequest` | `service_id: int64`, `expected_revision?: int64`, `configuration_json: string` (oneof change), `clear_configuration: google.protobuf.Empty` (oneof change) |
| <a id="pb-sbe-registry-v1-updateserviceconfigurationresponse"></a>`UpdateServiceConfigurationResponse` | `configuration_revision: int64` |
| <a id="pb-sbe-registry-v1-restoreserviceconfigurationrequest"></a>`RestoreServiceConfigurationRequest` | `service_id: int64`, `expected_revision?: int64`, `source_revision: int64` |
| <a id="pb-sbe-registry-v1-restoreserviceconfigurationresponse"></a>`RestoreServiceConfigurationResponse` | `configuration_revision: int64` |

<a id="grpc-serviceports"></a>

### sbe.ports.v1.ServicePorts

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `ReportPorts` | [`ReportPortsRequest`](#pb-sbe-ports-v1-reportportsrequest) | [`PortLease`](#pb-sbe-ports-v1-portlease) | 인스턴스 포트 보고·철회 |
| `ListPorts` | [`ListPortsRequest`](#pb-sbe-ports-v1-listportsrequest) | [`PortInventory`](#pb-sbe-ports-v1-portinventory) | 코어 및 서비스 인스턴스 포트 목록 조회 |

**sbe.ports.v1 메시지 필드** · [계약 파일](../contract/proto/service_ports.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-ports-v1-serviceport"></a>`ServicePort` | `protocol: string`, `port: int32` |
| <a id="pb-sbe-ports-v1-reportportsrequest"></a>`ReportPortsRequest` | `instance_id: string`, `ports: ServicePort[]` |
| <a id="pb-sbe-ports-v1-portlease"></a>`PortLease` | `expires_at: int64` |
| <a id="pb-sbe-ports-v1-listportsrequest"></a>`ListPortsRequest` | `service_caller: bool`, `after_id?: int64` |
| <a id="pb-sbe-ports-v1-instanceports"></a>`InstancePorts` | `service_id: int64`, `service_code: string`, `instance_id: string`, `ports: ServicePort[]`, `expires_at: int64` |
| <a id="pb-sbe-ports-v1-portinventory"></a>`PortInventory` | `core_ports: ServicePort[]`, `instances: InstancePorts[]`, `next_after_id?: int64` |

<a id="grpc-academics"></a>

### sbe.academics.v1.Academics

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `CreateUser` | [`CreateUserRequest`](#pb-sbe-academics-v1-createuserrequest) | [`AcademicId`](#pb-sbe-academics-v1-academicid) | 사용자와 학사 프로필 생성 |
| `GetProfile` | [`ProfileRequest`](#pb-sbe-academics-v1-profilerequest) | [`AcademicProfile`](#pb-sbe-academics-v1-academicprofile) | 학사 사용자 프로필 조회 |
| `CreateYear` | [`CreateYearRequest`](#pb-sbe-academics-v1-createyearrequest) | [`AcademicId`](#pb-sbe-academics-v1-academicid) | 학년도 생성 |
| `CreateSemester` | [`CreateSemesterRequest`](#pb-sbe-academics-v1-createsemesterrequest) | [`AcademicId`](#pb-sbe-academics-v1-academicid) | 학기 생성 |
| `CreateClass` | [`CreateClassRequest`](#pb-sbe-academics-v1-createclassrequest) | [`AcademicId`](#pb-sbe-academics-v1-academicid) | 학급 생성 |
| `SetPlacement` | [`SetPlacementRequest`](#pb-sbe-academics-v1-setplacementrequest) | [`PlacementResult`](#pb-sbe-academics-v1-placementresult) | 학년 배정 등록·변경 |
| `SetEnrollmentStatus` | [`SetEnrollmentStatusRequest`](#pb-sbe-academics-v1-setenrollmentstatusrequest) | [`PlacementResult`](#pb-sbe-academics-v1-placementresult) | 재적 상태 변경 |
| `ListPlacements` | [`ListPlacementsRequest`](#pb-sbe-academics-v1-listplacementsrequest) | [`PlacementPage`](#pb-sbe-academics-v1-placementpage) | 배정 이력 페이지 조회 |

**sbe.academics.v1 메시지 필드** · [계약 파일](../contract/proto/academics.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-academics-v1-academicid"></a>`AcademicId` | `id: int64` |
| <a id="pb-sbe-academics-v1-createuserrequest"></a>`CreateUserRequest` | `name: string`, `account_type: string`, `profile_number: string` |
| <a id="pb-sbe-academics-v1-profilerequest"></a>`ProfileRequest` | `user_id: int64` |
| <a id="pb-sbe-academics-v1-academicprofile"></a>`AcademicProfile` | `id: int64`, `name: string`, `account_type: string`, `profile_number?: string`, `version: int64`, `status: string` |
| <a id="pb-sbe-academics-v1-createyearrequest"></a>`CreateYearRequest` | `year: int32`, `start_date: string`, `end_date: string` |
| <a id="pb-sbe-academics-v1-createsemesterrequest"></a>`CreateSemesterRequest` | `year: int32`, `number: int32`, `start_date: string`, `end_date: string` |
| <a id="pb-sbe-academics-v1-createclassrequest"></a>`CreateClassRequest` | `year: int32`, `grade: int32`, `number: int32`, `name?: string`, `homeroom_teacher_id?: int64` |
| <a id="pb-sbe-academics-v1-setplacementrequest"></a>`SetPlacementRequest` | `student_id: int64`, `year: int32`, `class_id: int64`, `expected_revision?: int64`, `effective_date: string`, `student_number?: int32` |
| <a id="pb-sbe-academics-v1-placementresult"></a>`PlacementResult` | `enrollment_id: int64`, `revision: int64` |
| <a id="pb-sbe-academics-v1-listplacementsrequest"></a>`ListPlacementsRequest` | `student_id: int64`, `year: int32`, `before_revision?: int64` |
| <a id="pb-sbe-academics-v1-placementrecord"></a>`PlacementRecord` | `revision: int64`, `class_id?: int64`, `student_number?: int32`, `effective_date?: string`, `recorded_at: string`, `status: string`, `corrects_revision?: int64` |
| <a id="pb-sbe-academics-v1-placementpage"></a>`PlacementPage` | `placements: PlacementRecord[]`, `next_before_revision?: int64` |
| <a id="pb-sbe-academics-v1-setenrollmentstatusrequest"></a>`SetEnrollmentStatusRequest` | `student_id: int64`, `year: int32`, `status: string`, `expected_revision?: int64`, `effective_date: string` |

<a id="grpc-academicdirectory"></a>

### sbe.school.v1.AcademicDirectory

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `GetPlacement` | [`DirectoryPlacementRequest`](#pb-sbe-school-v1-directoryplacementrequest) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 학생의 지정일 배정 조회 |
| `GetRoster` | [`DirectoryRosterRequest`](#pb-sbe-school-v1-directoryrosterrequest) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 학급 명단 페이지 조회 |
| `ReadCatalog` | [`SchoolCatalogRead`](#pb-sbe-school-v1-schoolcatalogread) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 학사 카탈로그 목록·상세·현재 값 조회 |
| `SaveCatalog` | [`SchoolCatalogWrite`](#pb-sbe-school-v1-schoolcatalogwrite) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 학사 카탈로그 생성·수정 |
| `ClubMembership` | [`ClubMembershipRequest`](#pb-sbe-school-v1-clubmembershiprequest) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 동아리 회원 조회·추가·탈퇴 |
| `CorrectPlacement` | [`PlacementCorrectionRequest`](#pb-sbe-school-v1-placementcorrectionrequest) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 배정 이력 정정 |
| `PreviewBatch` | [`SchoolBatchPreview`](#pb-sbe-school-v1-schoolbatchpreview) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 일괄 변경 사전 검토 |
| `ApplyBatch` | [`SchoolBatchApply`](#pb-sbe-school-v1-schoolbatchapply) | [`SchoolDocument`](#pb-sbe-school-v1-schooldocument) | 검토한 일괄 변경 적용 |

**sbe.school.v1 메시지 필드** · [계약 파일](../contract/proto/academic_directory.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-school-v1-schooldocument"></a>`SchoolDocument` | `json: string` |
| <a id="pb-sbe-school-v1-directoryplacementrequest"></a>`DirectoryPlacementRequest` | `student_id?: int64`, `date?: string` |
| <a id="pb-sbe-school-v1-directoryrosterrequest"></a>`DirectoryRosterRequest` | `class_id: int64`, `date?: string`, `after_student_id: int64` |
| <a id="pb-sbe-school-v1-schoolcatalogread"></a>`SchoolCatalogRead` | `catalog: SchoolCatalog`, `id?: int64`, `current: bool`, `year?: int32`, `after_id: int64` |
| <a id="pb-sbe-school-v1-schoolcatalogwrite"></a>`SchoolCatalogWrite` | `catalog: SchoolCatalog`, `id?: int64`, `fields_json: string` |
| <a id="pb-sbe-school-v1-clubmembershiprequest"></a>`ClubMembershipRequest` | `club_id: int64`, `year: int32`, `user_id?: int64`, `action: MembershipAction`, `after_id: int64` |
| <a id="pb-sbe-school-v1-placementcorrectionrequest"></a>`PlacementCorrectionRequest` | `enrollment_id: int64`, `fields_json: string` |
| <a id="pb-sbe-school-v1-schoolbatchpreview"></a>`SchoolBatchPreview` | `fields_json: string` |
| <a id="pb-sbe-school-v1-schoolbatchapply"></a>`SchoolBatchApply` | `batch_id: string` |
| <a id="pb-sbe-school-v1-schoolcatalog"></a>`SchoolCatalog` | `SCHOOL_CATALOG_UNSPECIFIED=0`, `YEARS=1`, `SEMESTERS=2`, `CLASSES=3`, `DEPARTMENTS=4`, `CLUBS=5` |
| <a id="pb-sbe-school-v1-membershipaction"></a>`MembershipAction` | `MEMBERSHIP_ACTION_UNSPECIFIED=0`, `APPLY=1`, `APPROVE=2`, `LEAVE=3`, `HISTORY=4`, `MEMBERS=5`, `REJECT=6`, `APPLICATIONS=7` |

<a id="grpc-schoolbridge"></a>

### sbe.bridge.v1.SchoolBridge

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `ListRosterScopes` | [`ScopeListRequest`](#pb-sbe-bridge-v1-scopelistrequest) | [`ScopeList`](#pb-sbe-bridge-v1-scopelist) | 학급 명단 공개 범위 조회 |
| `SetRosterScope` | [`RosterScope`](#pb-sbe-bridge-v1-rosterscope) | [`ScopeVersion`](#pb-sbe-bridge-v1-scopeversion) | 학급 공개 범위 변경 |
| `StartSnapshot` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`Snapshot`](#pb-sbe-bridge-v1-snapshot) | 명단 스냅샷 생성 |
| `ReadSnapshot` | [`PageRequest`](#pb-sbe-bridge-v1-pagerequest) | [`RosterPage`](#pb-sbe-bridge-v1-rosterpage) | 명단 스냅샷 페이지 조회 |
| `ReadChanges` | [`PageRequest`](#pb-sbe-bridge-v1-pagerequest) | [`RosterPage`](#pb-sbe-bridge-v1-rosterpage) | 스냅샷 이후 변경분 조회 |
| `Delegate` | [`DelegationRequest`](#pb-sbe-bridge-v1-delegationrequest) | [`Delegation`](#pb-sbe-bridge-v1-delegation) | 사용자 위임 토큰 발급 |
| `Resolve` | [`ResolveRequest`](#pb-sbe-bridge-v1-resolverequest) | [`Subject`](#pb-sbe-bridge-v1-subject) | 위임 토큰과 대상 업무 권한 확인 |
| `DelegatedRoster` | [`ResolveRequest`](#pb-sbe-bridge-v1-resolverequest) | [`RosterPage`](#pb-sbe-bridge-v1-rosterpage) | 위임 범위의 학급 명단 조회 |
| `ResolveDirectoryGroup` | [`DirectorySource`](#pb-sbe-bridge-v1-directorysource) | [`DirectoryGroup`](#pb-sbe-bridge-v1-directorygroup) | 그룹 ID 변환 |
| `CreateDirectoryGroup` | [`NewDirectoryGroup`](#pb-sbe-bridge-v1-newdirectorygroup) | [`DirectoryGroup`](#pb-sbe-bridge-v1-directorygroup) | 사용자 지정 그룹 생성 |
| `ReplaceDirectoryMembers` | [`DirectoryMembership`](#pb-sbe-bridge-v1-directorymembership) | [`DirectoryGroup`](#pb-sbe-bridge-v1-directorygroup) | 구성원 교체 |
| `SetDirectoryGrant` | [`DirectoryGrant`](#pb-sbe-bridge-v1-directorygrant) | [`DirectoryGroup`](#pb-sbe-bridge-v1-directorygroup) | 교사 또는 서비스 공유·회수 |
| `FindDirectoryGroups` | [`DirectorySearch`](#pb-sbe-bridge-v1-directorysearch) | [`DirectoryGroups`](#pb-sbe-bridge-v1-directorygroups) | 승인 그룹 검색 |
| `FindDirectoryUsers` | [`DirectorySearch`](#pb-sbe-bridge-v1-directorysearch) | [`DirectoryUsers`](#pb-sbe-bridge-v1-directoryusers) | 승인 구성원 검색 |
| `ResolveDirectoryUsers` | [`DirectoryIds`](#pb-sbe-bridge-v1-directoryids) | [`DirectoryUsers`](#pb-sbe-bridge-v1-directoryusers) | 개별 사용자 확인 |
| `CreateDirectorySelection` | [`DirectorySelection`](#pb-sbe-bridge-v1-directoryselection) | [`DirectoryUsers`](#pb-sbe-bridge-v1-directoryusers) | 고정·동기화 명단 생성 |
| `MyDirectorySelections` | [`DirectorySelf`](#pb-sbe-bridge-v1-directoryself) | [`DirectoryMatches`](#pb-sbe-bridge-v1-directorymatches) | 본인 포함 선택 ID 조회 |
| `ReadDirectorySelection` | [`DirectoryRead`](#pb-sbe-bridge-v1-directoryread) | [`DirectoryUsers`](#pb-sbe-bridge-v1-directoryusers) | 명단 재조회 |

**sbe.bridge.v1 메시지 필드** · [계약 파일](../contract/proto/school_bridge.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-bridge-v1-rosterscope"></a>`RosterScope` | `service_id: int64`, `class_id: int64`, `granted: bool`, `expected_revision?: int64` |
| <a id="pb-sbe-bridge-v1-scopeversion"></a>`ScopeVersion` | `revision: int64` |
| <a id="pb-sbe-bridge-v1-snapshot"></a>`Snapshot` | `snapshot_id: string`, `change_cursor: int64`, `expires_at: string` |
| <a id="pb-sbe-bridge-v1-pagerequest"></a>`PageRequest` | `snapshot_id: string`, `after: int64`, `limit: int32` |
| <a id="pb-sbe-bridge-v1-rosterrow"></a>`RosterRow` | `enrollment_id: int64`, `revision: int64`, `student_id?: int64`, `academic_year?: int32`, `class_id?: int64`, `student_number?: int32`, `status?: string`, `operation: string` |
| <a id="pb-sbe-bridge-v1-rosterpage"></a>`RosterPage` | `entries: RosterRow[]`, `next_cursor: int64`, `has_more: bool` |
| <a id="pb-sbe-bridge-v1-delegationrequest"></a>`DelegationRequest` | `service_id: int64`, `scope: string`, `class_id?: int64` |
| <a id="pb-sbe-bridge-v1-delegation"></a>`Delegation` | `token: string`, `expires_at: string` |
| <a id="pb-sbe-bridge-v1-resolverequest"></a>`ResolveRequest` | `token: string`, `scope: string`, `class_id?: int64`, `after: int64`, `limit: int32`, `week_of?: string` |
| <a id="pb-sbe-bridge-v1-subject"></a>`Subject` | `user_id: int64`, `service_id: int64`, `class_id?: int64`, `days: DayClass[]`, `is_student?: bool` |
| <a id="pb-sbe-bridge-v1-scopelistrequest"></a>`ScopeListRequest` | `service_id: int64`, `after_class_id: int64` |
| <a id="pb-sbe-bridge-v1-scopelist"></a>`ScopeList` | `revision: int64`, `class_ids: int64[]`, `has_more: bool` |
| <a id="pb-sbe-bridge-v1-dayclass"></a>`DayClass` | `date: string`, `class_id?: int64` |
| <a id="pb-sbe-bridge-v1-directorysource"></a>`DirectorySource` | `kind: string`, `source_id: int64` |
| <a id="pb-sbe-bridge-v1-directorymembership"></a>`DirectoryMembership` | `group_id: int64`, `expected_revision: int64`, `user_ids: int64[]` |
| <a id="pb-sbe-bridge-v1-directorygrant"></a>`DirectoryGrant` | `group_id: int64`, `teacher_id?: int64`, `service_id?: int64`, `granted: bool`, `expires_at_unix_seconds?: int64` · `target`은 두 대상 중 하나만 지정 |
| <a id="pb-sbe-bridge-v1-directorygroup"></a>`DirectoryGroup` | `group_id: int64`, `kind: string`, `name: string`, `revision: int64` |
| <a id="pb-sbe-bridge-v1-directoryuser"></a>`DirectoryUser` | `user_id: int64`, `name: string` |
| <a id="pb-sbe-bridge-v1-directorysearch"></a>`DirectorySearch` | `token: string`, `query: string`, `kind: string`, `group_id?: int64`, `after_id: int64`, `limit: int32` |
| <a id="pb-sbe-bridge-v1-directoryids"></a>`DirectoryIds` | `token: string`, `user_ids: int64[]`, `after_id: int64`, `limit: int32` |
| <a id="pb-sbe-bridge-v1-directorygroups"></a>`DirectoryGroups` | `items: DirectoryGroup[]`, `next_after_id?: int64` |
| <a id="pb-sbe-bridge-v1-directoryusers"></a>`DirectoryUsers` | `items: DirectoryUser[]`, `next_after_id?: int64`, `selection_id?: string` |
| <a id="pb-sbe-bridge-v1-directoryselection"></a>`DirectorySelection` | `token: string`, `group_ids: int64[]`, `user_ids: int64[]`, `exclude_user_ids: int64[]`, `mode: string`, `limit: int32` |
| <a id="pb-sbe-bridge-v1-directoryread"></a>`DirectoryRead` | `selection_id: string`, `after_id: int64`, `limit: int32`, `token?: string` |
| <a id="pb-sbe-bridge-v1-directoryself"></a>`DirectorySelf` | `token: string` |
| <a id="pb-sbe-bridge-v1-directorymatches"></a>`DirectoryMatches` | `selection_ids: string[]` |

<a id="grpc-operations"></a>

### sbe.ops.v1.Operations

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `ListServices` | [`PageRequest`](#pb-sbe-ops-v1-pagerequest) | [`ServicePage`](#pb-sbe-ops-v1-servicepage) | 서비스 목록 조회 |
| `UpdateMetadata` | [`MetadataChange`](#pb-sbe-ops-v1-metadatachange) | [`Revision`](#pb-sbe-ops-v1-revision) | 서비스 이름·설명 변경 |
| `SetDependencies` | [`DependencyChange`](#pb-sbe-ops-v1-dependencychange) | [`Revision`](#pb-sbe-ops-v1-revision) | 필수 의존 서비스 목록 교체 |
| `ListAccounts` | [`ServicePageRequest`](#pb-sbe-ops-v1-servicepagerequest) | [`AccountPage`](#pb-sbe-ops-v1-accountpage) | 서비스 계정 목록 조회 |
| `SetAccountScopes` | [`AccountScopeChange`](#pb-sbe-ops-v1-accountscopechange) | [`Revision`](#pb-sbe-ops-v1-revision) | 계정 scope 전체 교체 |
| `RotateAccount` | [`RotationRequest`](#pb-sbe-ops-v1-rotationrequest) | [`Credential`](#pb-sbe-ops-v1-credential) | 서비스 계정 토큰 교체 |
| `ListMaintenance` | [`ServicePageRequest`](#pb-sbe-ops-v1-servicepagerequest) | [`MaintenancePage`](#pb-sbe-ops-v1-maintenancepage) | 점검 일정 조회 |
| `ScheduleMaintenance` | [`MaintenanceRequest`](#pb-sbe-ops-v1-maintenancerequest) | [`Revision`](#pb-sbe-ops-v1-revision) | 점검 일정 등록 |
| `ChangeMaintenance` | [`MaintenanceState`](#pb-sbe-ops-v1-maintenancestate) | [`Revision`](#pb-sbe-ops-v1-revision) | 점검 상태 변경 |
| `GetReadiness` | [`ServiceKey`](#pb-sbe-ops-v1-servicekey) | [`CatalogReadiness`](#pb-sbe-ops-v1-catalogreadiness) | 서비스 준비 상태 조회 |
| `GetSchema` | [`ServiceKey`](#pb-sbe-ops-v1-servicekey) | [`ConfigSchema`](#pb-sbe-ops-v1-configschema) | 설정 스키마 조회 |
| `SetSchema` | [`SchemaChange`](#pb-sbe-ops-v1-schemachange) | [`Revision`](#pb-sbe-ops-v1-revision) | 설정 스키마 변경 |
| `ValidateConfiguration` | [`ValidationRequest`](#pb-sbe-ops-v1-validationrequest) | [`Validation`](#pb-sbe-ops-v1-validation) | 설정 후보값 검사 |
| `ListFlags` | [`ServicePageRequest`](#pb-sbe-ops-v1-servicepagerequest) | [`FlagPage`](#pb-sbe-ops-v1-flagpage) | 기능 플래그 조회 |
| `SetFlag` | [`FlagChange`](#pb-sbe-ops-v1-flagchange) | [`Revision`](#pb-sbe-ops-v1-revision) | 기능 플래그 변경 |
| `EventTypes` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`EventTypesResponse`](#pb-sbe-ops-v1-eventtypesresponse) | 이벤트 유형 조회 |
| `Subscriptions` | [`ServiceKey`](#pb-sbe-ops-v1-servicekey) | [`SubscriptionsResponse`](#pb-sbe-ops-v1-subscriptionsresponse) | 지정 서비스 구독 조회 |
| `OwnSubscriptions` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`SubscriptionsResponse`](#pb-sbe-ops-v1-subscriptionsresponse) | 호출 서비스의 구독 조회 |
| `ListJobs` | [`JobQuery`](#pb-sbe-ops-v1-jobquery) | [`JobPage`](#pb-sbe-ops-v1-jobpage) | 지정 또는 호출 서비스 작업 목록 |
| `ListAttempts` | [`AttemptQuery`](#pb-sbe-ops-v1-attemptquery) | [`AttemptPage`](#pb-sbe-ops-v1-attemptpage) | 작업 시도 이력 조회 |
| `RedriveJob` | [`RedriveRequest`](#pb-sbe-ops-v1-redriverequest) | [`Revision`](#pb-sbe-ops-v1-revision) | 최종 실패 작업 재실행 |
| `SearchAudit` | [`AuditQuery`](#pb-sbe-ops-v1-auditquery) | [`AuditPage`](#pb-sbe-ops-v1-auditpage) | 감사·개인정보 접근 이력 조회 |
| `GetMetrics` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`Metrics`](#pb-sbe-ops-v1-metrics) | 운영 지표 조회 |
| `CoreReadiness` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`CoreHealth`](#pb-sbe-ops-v1-corehealth) | 코어 준비 상태 조회 |

**sbe.ops.v1 메시지 필드** · [계약 파일](../contract/proto/operations.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-ops-v1-pagerequest"></a>`PageRequest` | `before_id?: int64` |
| <a id="pb-sbe-ops-v1-servicekey"></a>`ServiceKey` | `service_id: int64` |
| <a id="pb-sbe-ops-v1-servicepagerequest"></a>`ServicePageRequest` | `service_id: int64`, `before_id?: int64` |
| <a id="pb-sbe-ops-v1-revision"></a>`Revision` | `id: int64`, `revision: int64` |
| <a id="pb-sbe-ops-v1-service"></a>`Service` | `id: int64`, `code: string`, `name: string`, `description?: string`, `status: string`, `revision: int64` |
| <a id="pb-sbe-ops-v1-servicepage"></a>`ServicePage` | `services: Service[]`, `next_before_id?: int64` |
| <a id="pb-sbe-ops-v1-metadatachange"></a>`MetadataChange` | `service_id: int64`, `expected_revision?: int64`, `name: string`, `description?: string` |
| <a id="pb-sbe-ops-v1-dependencychange"></a>`DependencyChange` | `service_id: int64`, `expected_revision?: int64`, `required_service_ids: int64[]` |
| <a id="pb-sbe-ops-v1-account"></a>`Account` | `id: int64`, `name: string`, `status: string`, `revision: int64`, `created_at: int64`, `scopes: string[]` |
| <a id="pb-sbe-ops-v1-accountpage"></a>`AccountPage` | `accounts: Account[]`, `next_before_id?: int64` |
| <a id="pb-sbe-ops-v1-accountscopechange"></a>`AccountScopeChange` | `service_id: int64`, `account_id: int64`, `expected_revision?: int64`, `scopes: string[]` |
| <a id="pb-sbe-ops-v1-rotationrequest"></a>`RotationRequest` | `service_id: int64`, `account_id: int64`, `expected_revision?: int64` |
| <a id="pb-sbe-ops-v1-credential"></a>`Credential` | `account_id: int64`, `access_token: string`, `revision: int64` |
| <a id="pb-sbe-ops-v1-maintenance"></a>`Maintenance` | `id: int64`, `start_at: int64`, `end_at: int64`, `reason: string`, `status: string`, `revision: int64` |
| <a id="pb-sbe-ops-v1-maintenancepage"></a>`MaintenancePage` | `windows: Maintenance[]`, `next_before_id?: int64` |
| <a id="pb-sbe-ops-v1-maintenancerequest"></a>`MaintenanceRequest` | `service_id: int64`, `start_at?: int64`, `end_at?: int64`, `reason: string` |
| <a id="pb-sbe-ops-v1-maintenancestate"></a>`MaintenanceState` | `service_id: int64`, `window_id: int64`, `expected_revision?: int64`, `status: string` |
| <a id="pb-sbe-ops-v1-catalogreadiness"></a>`CatalogReadiness` | `service_id: int64`, `service_status: string`, `catalog_ready: bool`, `inactive_dependencies: int64[]`, `under_maintenance: bool` |
| <a id="pb-sbe-ops-v1-configschema"></a>`ConfigSchema` | `revision: int64`, `schema_json?: string` |
| <a id="pb-sbe-ops-v1-schemachange"></a>`SchemaChange` | `service_id: int64`, `expected_revision?: int64`, `schema_json?: string` |
| <a id="pb-sbe-ops-v1-validationrequest"></a>`ValidationRequest` | `service_id: int64`, `configuration_json: string` |
| <a id="pb-sbe-ops-v1-validation"></a>`Validation` | `valid: bool`, `schema_revision: int64` |
| <a id="pb-sbe-ops-v1-flag"></a>`Flag` | `id: int64`, `code: string`, `name: string`, `enabled: bool`, `revision: int64` |
| <a id="pb-sbe-ops-v1-flagpage"></a>`FlagPage` | `features: Flag[]`, `next_before_id?: int64` |
| <a id="pb-sbe-ops-v1-flagchange"></a>`FlagChange` | `service_id: int64`, `code: string`, `name: string`, `enabled?: bool`, `expected_revision?: int64` |
| <a id="pb-sbe-ops-v1-eventtype"></a>`EventType` | `type: string`, `version: int32` |
| <a id="pb-sbe-ops-v1-eventtypesresponse"></a>`EventTypesResponse` | `events: EventType[]` |
| <a id="pb-sbe-ops-v1-subscriptionsresponse"></a>`SubscriptionsResponse` | `event_types: string[]` |
| <a id="pb-sbe-ops-v1-jobquery"></a>`JobQuery` | `service_id?: int64`, `status?: string`, `before_id?: int64` |
| <a id="pb-sbe-ops-v1-job"></a>`Job` | `id: int64`, `type: string`, `status: string`, `attempts: int64`, `max_attempts: int64`, `available_at: int64`, `error_code?: string` |
| <a id="pb-sbe-ops-v1-jobpage"></a>`JobPage` | `jobs: Job[]`, `next_before_id?: int64` |
| <a id="pb-sbe-ops-v1-attemptquery"></a>`AttemptQuery` | `service_id?: int64`, `job_id: int64`, `before_id?: int64` |
| <a id="pb-sbe-ops-v1-attempt"></a>`Attempt` | `id: int64`, `number: int64`, `status: string`, `started_at: int64`, `finished_at?: int64`, `error_code?: string` |
| <a id="pb-sbe-ops-v1-attemptpage"></a>`AttemptPage` | `attempts: Attempt[]`, `next_before_id?: int64` |
| <a id="pb-sbe-ops-v1-redriverequest"></a>`RedriveRequest` | `service_id: int64`, `job_id: int64`, `expected_attempts?: int64` |
| <a id="pb-sbe-ops-v1-auditquery"></a>`AuditQuery` | `before_id?: int64`, `actor_user_id?: int64`, `target_user_id?: int64`, `service_id?: int64`, `request_id?: string`, `from_time?: int64`, `until_time?: int64`, `privacy: bool` |
| <a id="pb-sbe-ops-v1-auditrecord"></a>`AuditRecord` | `id: int64`, `actor_type: string`, `actor_user_id?: int64`, `service_id?: int64`, `action: string`, `result: string`, `resource_type?: string`, `resource_id?: string`, `request_id?: string`, `occurred_at: int64`, `actor_service_account_id?: int64`, `target_service_account_id?: int64`, `permission_id?: int64`, `previous_status?: string`, `new_status?: string`, `revision?: int64` |
| <a id="pb-sbe-ops-v1-auditpage"></a>`AuditPage` | `entries: AuditRecord[]`, `next_before_id?: int64` |
| <a id="pb-sbe-ops-v1-metrics"></a>`Metrics` | `waiting_jobs: int64`, `running_jobs: int64`, `dead_letter_jobs: int64`, `waiting_events: int64`, `dead_letter_events: int64`, `oldest_ready_job_age_seconds: int64`, `pool_size: int64`, `idle_connections: int64` |
| <a id="pb-sbe-ops-v1-corehealth"></a>`CoreHealth` | `database_ready: bool` |

<a id="grpc-eventexecution"></a>

### sbe.execution.v1.EventExecution

| 메서드 | 요청 | 반환 | 기능 |
| --- | --- | --- | --- |
| `SetSubscription` | [`SetSubscriptionRequest`](#pb-sbe-execution-v1-setsubscriptionrequest) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 서비스 이벤트 구독 설정 |
| `ScheduleTask` | [`ScheduleTaskRequest`](#pb-sbe-execution-v1-scheduletaskrequest) | [`JobId`](#pb-sbe-execution-v1-jobid) | 작업 예약 |
| `CancelTask` | [`JobId`](#pb-sbe-execution-v1-jobid) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 작업 취소 |
| `ClaimJob` | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | [`ClaimJobResponse`](#pb-sbe-execution-v1-claimjobresponse) | 작업 수령 및 lease 발급 |
| `AckJob` | [`JobReceipt`](#pb-sbe-execution-v1-jobreceipt) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 수령한 작업 완료 처리 |
| `NackJob` | [`JobReceipt`](#pb-sbe-execution-v1-jobreceipt) | [`google.protobuf.Empty`](#pb-google-protobuf-empty) | 수령한 작업 실패 처리 |
| `GetJob` | [`JobId`](#pb-sbe-execution-v1-jobid) | [`JobStatus`](#pb-sbe-execution-v1-jobstatus) | 작업 상태 조회 |

**sbe.execution.v1 메시지 필드** · [계약 파일](../contract/proto/event_execution.proto)

| 메시지·열거형 | 필드명과 protobuf 타입 |
| --- | --- |
| <a id="pb-sbe-execution-v1-setsubscriptionrequest"></a>`SetSubscriptionRequest` | `service_id: int64`, `event_type: string`, `enabled?: bool` |
| <a id="pb-sbe-execution-v1-scheduletaskrequest"></a>`ScheduleTaskRequest` | `task_key: string`, `run_at_unix_seconds?: int64`, `idempotency_key: string` |
| <a id="pb-sbe-execution-v1-jobid"></a>`JobId` | `job_id: int64` |
| <a id="pb-sbe-execution-v1-jobreceipt"></a>`JobReceipt` | `job_id: int64`, `lease_token: string` |
| <a id="pb-sbe-execution-v1-jobdelivery"></a>`JobDelivery` | `job_id: int64`, `event_id?: string`, `event_type: string`, `event_version: int32`, `payload_json: string`, `attempt: int64`, `lease_token: string`, `lease_until_unix_seconds: int64` |
| <a id="pb-sbe-execution-v1-claimjobresponse"></a>`ClaimJobResponse` | `job?: JobDelivery` |
| <a id="pb-sbe-execution-v1-jobstatus"></a>`JobStatus` | `job_id: int64`, `status: string`, `attempts: int64`, `max_attempts: int64`, `available_at_unix_seconds: int64` |

<a id="grpc-health"></a>

### grpc.health.v1.Health

Rust가 별도로 등록한 표준 상태 확인 서비스입니다. 이 서버는 전체 상태를 빈 서비스 이름(`""`)으로 등록하고 DB 준비 여부를 5초 주기로 갱신합니다. 업무 RPC용 게이트웨이 토큰 인터셉터는 이 서비스에 적용되지 않습니다.

| 메서드 | 입력 | 반환 타입과 동작 |
| --- | --- | --- |
| `Check` | `HealthCheckRequest {service: string}` | 단일 `HealthCheckResponse {status: ServingStatus}`. 현재 전체 상태 조회에는 `service=""`를 보냅니다. |
| `Watch` | `HealthCheckRequest {service: string}` | 서버 스트림 `HealthCheckResponse {status: ServingStatus}`. 현재 상태와 이후 변경을 전달합니다. |

`ServingStatus`는 `UNKNOWN=0`, `SERVING=1`, `NOT_SERVING=2`, `SERVICE_UNKNOWN=3`입니다. 이 코어가 등록한 전체 상태는 모니터 시작 직전과 종료 시 `NOT_SERVING`, DB 확인 성공 시 `SERVING`입니다.
