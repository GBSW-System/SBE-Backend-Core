package com.mirukusora26.sbe.operations;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.ops.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import java.util.List;

import static com.mirukusora26.sbe.web.JsonInput.requireLong;
import static com.mirukusora26.sbe.web.JsonInput.requireString;

/** 서비스 운영자가 서비스 계정, 점검 일정, 설정 스키마, 작업, 감사 기록과 지표를 관리하는 API다. */
@RestController
public class OperationsController {
    /** 관리자가 등록된 서비스를 조회하는 기본 경로. */
    private static final String SERVICES = "/admin/services";
    /** 대상 서비스 ID를 지정하는 관리 경로의 공통 부분. */
    private static final String SERVICE = SERVICES + "/{serviceId}";
    /** 서비스에 속한 계정 조회 및 자격 증명 변경 경로. */
    private static final String ACCOUNTS = SERVICE + "/accounts";
    /** 서비스의 점검 일정 관리 경로. */
    private static final String WINDOWS = SERVICE + "/maintenance";
    /** 설정값과 별도로 관리하는 검증 스키마 경로. */
    private static final String SCHEMA = SERVICE + "/configuration/schema";
    /** 관리자가 서비스별 기능 플래그를 읽고 쓰는 경로. */
    private static final String FEATURES = SERVICE + "/features";
    /** 서비스 ID를 지정해 작업을 조사하는 관리자 경로. */
    private static final String ADMIN_JOBS = SERVICE + "/jobs";
    /** 서비스 계정 자신의 작업을 조회하는 경로. */
    private static final String OWN_JOBS = "/service-account/jobs";
    /** 서비스 계정 자신의 이벤트 구독을 조회하는 경로. */
    private static final String OWN_SUBSCRIPTIONS = "/service-account/subscriptions";
    /** 서비스 계정에 보이는 기능 플래그 조회 경로. */
    private static final String OWN_FEATURES = "/service-account/features";
    /** 관리자가 일반 감사 기록을 검색하는 경로. */
    private static final String AUDIT = "/admin/audit";
    /** 개인정보 접근 감사 기록을 별도 권한으로 검색하는 경로. */
    private static final String PRIVATE_ACCESS = "/admin/privacy/access";
    /** 등록된 이벤트 유형과 버전 조회 경로. */
    private static final String EVENTS = "/admin/events/types";
    /** 큐 및 데이터베이스 풀 운영 지표 조회 경로. */
    private static final String METRICS = "/admin/ops/metrics";
    /** Rust 코어가 직접 검사한 DB 준비 상태 조회 경로. */
    private static final String READY = "/admin/ops/readiness";

    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final OperationsGrpc.OperationsBlockingStub stub;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    /**
     * 공유 gRPC 채널로 운영 관리 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    OperationsController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = OperationsGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    /**
     * 현재 인증 헤더를 운영 RPC 스텁에 연결한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 게이트웨이와 호출자 정보가 붙은 운영 스텁
     */
    private OperationsGrpc.OperationsBlockingStub rpc(String bearer) {
        return gateway.forSession(stub, bearer);
    }

    /**
     * 서비스 ID 하나를 운영 RPC의 대상 메시지로 변환한다.
     *
     * @param id 대상 리소스 ID
     * @return 대상 서비스 키
     */
    private static ServiceKey key(long id) {
        return ServiceKey.newBuilder().setServiceId(id).build();
    }

    /**
     * 서비스 ID와 선택적인 이전 페이지 커서로 조회 조건을 구성한다.
     *
     * @param id 대상 리소스 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @return 서비스 범위의 목록 요청
     */
    private static ServicePageRequest page(long id, Long beforeId) {
        var b = ServicePageRequest.newBuilder().setServiceId(id);
        if (beforeId != null) b.setBeforeId(beforeId);
        return b.build();
    }

    /**
     * 응답에 캐시 저장 금지를 적용해 호출자에게만 처리 결과를 전달한다.
     *
     * @param body 응답으로 보낼 본문
     * @return 본문과 no-store 헤더를 담은 HTTP 200 응답
     */
    private static ResponseEntity<?> ok(Object body) {
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    /**
     * 운영 목록의 항목과 이전 ID 방향으로 이어지는 다음 커서다.
     *
     * @param <T> 응답 본문 또는 페이지 항목 타입
     * @param items 현재 페이지의 항목
     * @param nextBeforeId 다음 페이지에서 이 ID보다 앞선 항목을 조회하는 커서
     */
    record Page<T>(List<T> items, Long nextBeforeId) {}
    /**
     * 운영 리소스 변경이 끝난 뒤 받은 식별자와 리비전이다.
     *
     * @param id 대상 리소스 ID
     * @param revision 데이터의 변경 버전
     */
    record Version(long id, long revision) {
        /**
         * 코어 응답에서 HTTP로 공개할 식별자와 새 리비전 필드를 옮긴다.
         *
         * @param r 코어가 반환한 RPC 응답
         * @return 식별자와 새 리비전을 담은 HTTP 응답 모델
         */
        static Version from(Revision r) { return new Version(r.getId(), r.getRevision()); }
    }
    /**
     * 서비스 목록에 노출하는 기본 정보, 운영 상태와 리비전이다.
     *
     * @param id 대상 리소스 ID
     * @param code 대상을 구분하는 코드
     * @param name 표시 이름
     * @param description 서비스에 표시할 설명
     * @param status 대상의 상태 값
     * @param revision 데이터의 변경 버전
     */
    record ServiceView(long id, String code, String name, String description, String status, long revision) {}
    /**
     * 서비스 계정의 상태와 작업 범위를 확인하는 조회 응답이다.
     *
     * @param id 대상 리소스 ID
     * @param name 표시 이름
     * @param status 대상의 상태 값
     * @param revision 데이터의 변경 버전
     * @param createdAt 객체가 생성된 시각
     * @param scopes 서비스 계정에 부여된 작업 범위 목록
     */
    record AccountView(long id, String name, String status, long revision, long createdAt, List<String> scopes) {}
    /**
     * 서비스 계정의 자격 증명을 교체한 직후에 전달하는 새 토큰이다.
     *
     * @param accountId 서비스 계정 ID
     * @param accessToken 호출 시 Bearer 헤더에 넣을 원본 토큰
     * @param revision 데이터의 변경 버전
     */
    record Secret(long accountId, String accessToken, long revision) {
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override public String toString() { return "ServiceCredential[redacted]"; }
    }
    /**
     * 서비스 점검의 시작·종료 시각과 사유, 상태를 담는다.
     *
     * @param id 대상 리소스 ID
     * @param startAt 점검 시작 예정 시각
     * @param endAt 점검 종료 예정 시각
     * @param reason 점검을 예약한 사유
     * @param status 대상의 상태 값
     * @param revision 데이터의 변경 버전
     */
    record Window(long id, long startAt, long endAt, String reason, String status, long revision) {}
    /**
     * 서비스 상태와 필수 의존 서비스, 점검 여부를 종합해 표시하는 준비 상태다.
     *
     * @param serviceId 대상 서비스 ID
     * @param serviceStatus 서비스의 활성화 상태
     * @param catalogReady 코어가 판정한 서비스 카탈로그 준비 여부
     * @param inactiveDependencies 활성 상태가 아닌 필수 의존 서비스 ID 목록
     * @param underMaintenance 현재 서비스가 점검 중인지 여부
     */
    record Readiness(long serviceId, String serviceStatus, boolean catalogReady, List<Long> inactiveDependencies, boolean underMaintenance) {}
    /**
     * 서비스 설정에 적용할 JSON 스키마와 스키마 리비전이다.
     *
     * @param revision 데이터의 변경 버전
     * @param schema 서비스 설정 검증에 사용하는 JSON 스키마
     */
    record Schema(long revision, JsonNode schema) {}
    /**
     * 설정이 스키마와 일치하는지와 어느 리비전으로 검증했는지를 나타낸다.
     *
     * @param valid 설정이 스키마에 맞는지 여부
     * @param schemaRevision 검증할 때 적용한 설정 스키마의 리비전
     */
    record SchemaCheck(boolean valid, long schemaRevision) {}
    /**
     * 서비스 기능 플래그의 키·표시 이름·활성 상태와 리비전이다.
     *
     * @param id 대상 리소스 ID
     * @param code 대상을 구분하는 코드
     * @param name 표시 이름
     * @param enabled 기능 또는 구독의 활성 여부
     * @param revision 데이터의 변경 버전
     */
    record Feature(long id, String code, String name, boolean enabled, long revision) {}
    /**
     * 구독할 수 있는 이벤트 유형과 페이로드 스키마 버전이다.
     *
     * @param type 이벤트 또는 작업의 종류
     * @param version 유형이 사용하는 스키마 버전
     */
    record Event(String type, int version) {}
    /**
     * 작업의 현재 상태와 누적 시도 횟수, 다시 실행할 수 있는 시각을 담는다.
     *
     * @param id 대상 리소스 ID
     * @param type 이벤트 또는 작업의 종류
     * @param status 대상의 상태 값
     * @param attempts 지금까지의 작업 시도 횟수
     * @param maxAttempts 허용되는 최대 작업 시도 횟수
     * @param availableAt 작업을 실행할 수 있는 시각
     * @param errorCode 실패 시 기록된 오류 코드
     */
    record JobView(long id, String type, String status, long attempts, long maxAttempts, long availableAt, String errorCode) {}
    /**
     * 개별 작업 시도의 순번, 시작·종료 시각과 결과다.
     *
     * @param id 대상 리소스 ID
     * @param number 작업 시도의 순번
     * @param status 대상의 상태 값
     * @param startedAt 작업 시도를 시작한 시각
     * @param finishedAt 시도 종료 시각
     * @param errorCode 실패 시 기록된 오류 코드
     */
    record AttemptView(long id, long number, String status, long startedAt, Long finishedAt, String errorCode) {}
    /**
     * 감사 대상 리소스와 수행자, 요청 추적 ID, 처리 결과를 담는다.
     *
     * @param id 대상 리소스 ID
     * @param actorType 행위를 수행한 주체의 유형
     * @param actorUserId 행위를 수행한 사용자 ID
     * @param serviceId 대상 서비스 ID
     * @param action 감사 대상 작업의 이름
     * @param result 감사 대상 작업의 성공·실패 결과
     * @param resourceType 감사 대상 리소스 종류
     * @param resourceId 감사 대상 리소스 ID
     * @param requestId Java 로그와 Rust 작업을 연결하는 요청 추적 ID
     * @param occurredAt 감사 대상 행위가 발생한 시각
     */
    record AuditView(long id, String actorType, Long actorUserId, Long serviceId, String action, String result,
                    String resourceType, String resourceId, String requestId, long occurredAt, Long actorServiceAccountId,
                    Long targetServiceAccountId, Long permissionId, String previousStatus, String newStatus, Long revision) {}
    /**
     * 대기·실행·최종 실패 작업 및 이벤트와 DB 연결 풀 상태를 요약한다.
     *
     * @param waitingJobs 실행을 기다리는 작업 수
     * @param runningJobs 현재 실행 중인 작업 수
     * @param deadLetterJobs 최종 실패한 작업 수
     * @param waitingEvents 발행을 기다리는 이벤트 수
     * @param deadLetterEvents 최종 실패한 이벤트 수
     * @param oldestReadyJobAgeSeconds 실행 가능한 가장 오래된 작업이 기다린 시간(초)
     * @param poolSize 데이터베이스 연결 풀의 연결 수
     * @param idleConnections 현재 유휴 상태인 DB 연결 수
     */
    record MetricView(long waitingJobs, long runningJobs, long deadLetterJobs, long waitingEvents,
                      long deadLetterEvents, long oldestReadyJobAgeSeconds, long poolSize, long idleConnections) {}
    /**
     * 코어가 현재 데이터베이스에 접근할 수 있는지를 나타낸다.
     *
     * @param databaseReady 코어의 데이터베이스 연결 검사 결과
     */
    record CoreReadiness(boolean databaseReady) {}

    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                p.matcher(HttpMethod.GET, SERVICES),
                p.matcher(HttpMethod.GET, ACCOUNTS),
                p.matcher(HttpMethod.GET, WINDOWS),
                p.matcher(HttpMethod.GET, SERVICE + "/readiness"),
                p.matcher(HttpMethod.GET, SCHEMA),
                p.matcher(HttpMethod.GET, FEATURES),
                p.matcher(HttpMethod.GET, OWN_FEATURES),
                p.matcher(HttpMethod.GET, EVENTS),
                p.matcher(HttpMethod.GET, SERVICE + "/subscriptions"),
                p.matcher(HttpMethod.GET, OWN_SUBSCRIPTIONS),
                p.matcher(HttpMethod.GET, OWN_JOBS),
                p.matcher(HttpMethod.GET, OWN_JOBS + "/{jobId}/attempts"),
                p.matcher(HttpMethod.GET, ADMIN_JOBS),
                p.matcher(HttpMethod.GET, ADMIN_JOBS + "/{jobId}/attempts"),
                p.matcher(HttpMethod.GET, AUDIT),
                p.matcher(HttpMethod.GET, PRIVATE_ACCESS),
                p.matcher(HttpMethod.GET, METRICS),
                p.matcher(HttpMethod.GET, READY)
        };
    }

    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                p.matcher(HttpMethod.PUT, SERVICE + "/metadata"),
                p.matcher(HttpMethod.PUT, SERVICE + "/dependencies"),
                p.matcher(HttpMethod.POST, ACCOUNTS + "/{accountId}/rotate"),
                p.matcher(HttpMethod.PUT, ACCOUNTS + "/{accountId}/scopes"),
                p.matcher(HttpMethod.POST, WINDOWS),
                p.matcher(HttpMethod.PUT, WINDOWS + "/{windowId}/status"),
                p.matcher(HttpMethod.PUT, SCHEMA),
                p.matcher(HttpMethod.POST, SERVICE + "/configuration/validate"),
                p.matcher(HttpMethod.PUT, FEATURES + "/{code}"),
                p.matcher(HttpMethod.POST, ADMIN_JOBS + "/{jobId}/redrive")
        };
    }

    /**
     * 등록된 학교 서비스를 페이지 단위로 조회한다.
     *
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스 기본 정보와 다음 커서
     */
    @GetMapping(SERVICES)
    ResponseEntity<?> services(@RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = PageRequest.newBuilder();
        if (beforeId != null) b.setBeforeId(beforeId);
        var r = rpc(bearer).listServices(b.build());
        return ok(new Page<>(r.getServicesList().stream().map(x -> new ServiceView(x.getId(), x.getCode(), x.getName(), x.hasDescription() ? x.getDescription() : null, x.getStatus(), x.getRevision())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    /**
     * 기대 리비전을 제시해 서비스 표시 정보를 갱신한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param body {@code expectedRevision}, {@code name}, {@code description} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 변경한 서비스 ID와 리비전
     */
    @PutMapping(value = SERVICE + "/metadata", consumes = "application/json")
    ResponseEntity<?> metadata(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = MetadataChange.newBuilder().setServiceId(serviceId)
                .setExpectedRevision(requireLong(body.path("expectedRevision"))).setName(requireString(body.path("name")));
        if (body.hasNonNull("description")) b.setDescription(requireString(body.path("description")));
        return ok(Version.from(rpc(bearer).updateMetadata(b.build())));
    }

    /**
     * 서비스의 필수 의존 서비스 목록 전체를 요청한 ID들로 교체한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param body {@code expectedRevision}, {@code requiredServiceIds} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 변경한 서비스 ID와 리비전
     */
    @PutMapping(value = SERVICE + "/dependencies", consumes = "application/json")
    ResponseEntity<?> dependencies(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = DependencyChange.newBuilder().setServiceId(serviceId)
                .setExpectedRevision(requireLong(body.path("expectedRevision")));
        var ids = body.path("requiredServiceIds");
        if (!ids.isArray() || ids.size() > 64) throw Status.INVALID_ARGUMENT.asRuntimeException();
        for (var id : ids) b.addRequiredServiceIds(requireLong(id));
        return ok(Version.from(rpc(bearer).setDependencies(b.build())));
    }

    /**
     * 서비스가 소유한 계정과 각 계정에 부여된 scope를 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스 계정 페이지
     */
    @GetMapping(ACCOUNTS)
    ResponseEntity<?> accounts(@PathVariable long serviceId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).listAccounts(page(serviceId, beforeId));
        return ok(new Page<>(r.getAccountsList().stream().map(x -> new AccountView(x.getId(), x.getName(), x.getStatus(), x.getRevision(), x.getCreatedAt(), x.getScopesList())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    /**
     * 서비스 계정의 scope 전체를 기대 리비전과 함께 변경한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param accountId 서비스 계정 ID
     * @param body {@code expectedRevision}, {@code scopes} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 변경한 계정의 ID와 리비전
     */
    @PutMapping(value = ACCOUNTS + "/{accountId}/scopes", consumes = "application/json")
    ResponseEntity<?> accountScopes(@PathVariable long serviceId, @PathVariable long accountId,
            @RequestBody ObjectNode body, @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = AccountScopeChange.newBuilder().setServiceId(serviceId).setAccountId(accountId)
                .setExpectedRevision(requireLong(body.path("expectedRevision")));
        var scopes = body.path("scopes");
        if (!scopes.isArray()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        for (var scope : scopes) b.addScopes(requireString(scope));
        return ok(Version.from(rpc(bearer).setAccountScopes(b.build())));
    }

    /**
     * 계정 자격 증명을 교체하고 새 서비스 토큰을 발급한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param accountId 서비스 계정 ID
     * @param body {@code expectedRevision} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 캐시 저장이 금지된 새 토큰과 리비전
     */
    @PostMapping(value = ACCOUNTS + "/{accountId}/rotate", consumes = "application/json")
    ResponseEntity<?> rotate(@PathVariable long serviceId,
            @PathVariable long accountId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).rotateAccount(RotationRequest.newBuilder().setServiceId(serviceId).setAccountId(accountId)
                .setExpectedRevision(requireLong(body.path("expectedRevision"))).build());
        return ok(new Secret(r.getAccountId(), r.getAccessToken(), r.getRevision()));
    }

    /**
     * 서비스의 점검 일정을 이전 ID 방향으로 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스 점검 일정 페이지
     */
    @GetMapping(WINDOWS)
    ResponseEntity<?> windows(@PathVariable long serviceId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).listMaintenance(page(serviceId, beforeId));
        return ok(new Page<>(r.getWindowsList().stream().map(x -> new Window(x.getId(), x.getStartAt(), x.getEndAt(), x.getReason(), x.getStatus(), x.getRevision())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    /**
     * 시작·종료 시각과 점검 사유를 코어에 보내 일정을 등록한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param body {@code reason}, {@code startAt}, {@code endAt} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 등록된 점검 일정의 ID와 리비전
     */
    @PostMapping(value = WINDOWS, consumes = "application/json")
    ResponseEntity<?> schedule(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = MaintenanceRequest.newBuilder().setServiceId(serviceId).setReason(requireString(body.path("reason")))
                .setStartAt(requireLong(body.path("startAt"))).setEndAt(requireLong(body.path("endAt")));
        return ok(Version.from(rpc(bearer).scheduleMaintenance(b.build())));
    }

    /**
     * 특정 점검 일정의 상태를 기대 리비전과 함께 변경한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param windowId 대상 점검 일정 ID
     * @param body {@code expectedRevision}, {@code status} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 변경된 일정 ID와 리비전
     */
    @PutMapping(value = WINDOWS + "/{windowId}/status", consumes = "application/json")
    ResponseEntity<?> transition(@PathVariable long serviceId,
            @PathVariable long windowId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = MaintenanceState.newBuilder().setServiceId(serviceId).setWindowId(windowId)
                .setExpectedRevision(requireLong(body.path("expectedRevision"))).setStatus(requireString(body.path("status")));
        return ok(Version.from(rpc(bearer).changeMaintenance(b.build())));
    }

    /**
     * 서비스의 활성 상태, 점검 기간과 비활성 의존 서비스를 확인한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스의 준비 상태
     */
    @GetMapping(SERVICE + "/readiness")
    ResponseEntity<?> readiness(@PathVariable long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).getReadiness(key(serviceId));
        return ok(new Readiness(r.getServiceId(), r.getServiceStatus(), r.getCatalogReady(), r.getInactiveDependenciesList(), r.getUnderMaintenance()));
    }

    /**
     * 서비스 설정에 적용되는 JSON 스키마와 버전을 읽는다.
     *
     * @param serviceId 대상 서비스 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 현재 설정 스키마와 리비전
     */
    @GetMapping(SCHEMA)
    ResponseEntity<?> schema(@PathVariable long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).getSchema(key(serviceId));
        return ok(new Schema(r.getRevision(), r.hasSchemaJson() ? json.readTree(r.getSchemaJson()) : null));
    }

    /**
     * 기대 리비전과 함께 설정 스키마를 저장하거나 비운다.
     *
     * @param serviceId 대상 서비스 ID
     * @param body {@code expectedRevision}, {@code schema} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 변경 결과 리비전
     */
    @PutMapping(value = SCHEMA, consumes = "application/json")
    ResponseEntity<?> schemaChange(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = SchemaChange.newBuilder().setServiceId(serviceId).setExpectedRevision(requireLong(body.path("expectedRevision")));
        if (!body.has("schema")) throw Status.INVALID_ARGUMENT.asRuntimeException();
        if (body.hasNonNull("schema")) b.setSchemaJson(json.writeValueAsString(body.get("schema")));
        return ok(Version.from(rpc(bearer).setSchema(b.build())));
    }

    /**
     * 입력한 설정을 서비스 스키마와 대조한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param body {@code configuration} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 검증 결과와 적용한 스키마 버전
     */
    @PostMapping(value = SERVICE + "/configuration/validate", consumes = "application/json")
    ResponseEntity<?> validate(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        if (!body.has("configuration")) throw Status.INVALID_ARGUMENT.asRuntimeException();
        var r = rpc(bearer).validateConfiguration(ValidationRequest.newBuilder().setServiceId(serviceId)
                .setConfigurationJson(json.writeValueAsString(body.get("configuration"))).build());
        return ok(new SchemaCheck(r.getValid(), r.getSchemaRevision()));
    }

    /**
     * 지정 서비스의 기능 플래그를 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 기능 플래그 페이지
     */
    @GetMapping(FEATURES)
    ResponseEntity<?> flags(@PathVariable long serviceId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        if (serviceId <= 0) throw Status.INVALID_ARGUMENT.asRuntimeException();
        return featurePage(serviceId, beforeId, bearer);
    }

    /**
     * 서비스 계정의 자격 증명으로 자신에게 해당하는 기능 플래그를 조회한다.
     *
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 호출 서비스에 속하는 플래그 페이지
     */
    @GetMapping(OWN_FEATURES)
    ResponseEntity<?> ownFlags(@RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        // 서비스 ID로 0을 보내면 코어가 호출 계정의 토큰에서 조회 대상을 결정한다.
        return featurePage(0, beforeId, bearer);
    }

    /**
     * 코드를 키로 기능 이름과 활성 상태를 기대 리비전에 맞춰 저장한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param code 대상을 구분하는 코드
     * @param body {@code enabled}, {@code name}, {@code expectedRevision} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 저장된 플래그 ID와 리비전
     */
    @PutMapping(value = FEATURES + "/{code}", consumes = "application/json")
    ResponseEntity<?> setFlag(@PathVariable long serviceId,
            @PathVariable String code,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        if (!body.path("enabled").isBoolean()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        var b = FlagChange.newBuilder().setServiceId(serviceId).setCode(code).setName(requireString(body.path("name")))
                .setEnabled(body.get("enabled").booleanValue()).setExpectedRevision(requireLong(body.path("expectedRevision")));
        return ok(Version.from(rpc(bearer).setFlag(b.build())));
    }

    /**
     * 코어에 등록된 이벤트 유형과 버전을 조회한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 구독할 수 있는 이벤트 목록
     */
    @GetMapping(EVENTS)
    ResponseEntity<?> eventTypes(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).eventTypes(Empty.getDefaultInstance());
        return ok(r.getEventsList().stream().map(x -> new Event(x.getType(), x.getVersion())).toList());
    }

    /**
     * 인증한 서비스 계정의 이벤트 구독을 조회한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 호출 서비스의 구독 이벤트 유형
     */
    @GetMapping(OWN_SUBSCRIPTIONS)
    ResponseEntity<?> ownSubscriptions(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return ok(rpc(bearer).ownSubscriptions(Empty.getDefaultInstance()).getEventTypesList());
    }

    /**
     * 운영 권한으로 특정 서비스의 이벤트 구독을 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 지정 서비스의 구독 이벤트 유형
     */
    @GetMapping(SERVICE + "/subscriptions")
    ResponseEntity<?> subscriptions(@PathVariable long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return ok(rpc(bearer).subscriptions(key(serviceId)).getEventTypesList());
    }

    /**
     * 호출한 서비스 계정에 속한 작업을 상태와 커서로 조회한다.
     *
     * @param status 대상의 상태 값
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스 작업 페이지
     */
    @GetMapping(OWN_JOBS)
    ResponseEntity<?> ownJobs(@RequestParam(required = false) String status,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        // 서비스 계정의 대상은 토큰으로 결정되므로 관리자용 serviceId 필터를 비워 둔다.
        return jobs(null, status, beforeId, bearer);
    }

    /**
     * 호출한 서비스 계정이 접근할 수 있는 작업의 시도를 조회한다.
     *
     * @param jobId 처리 대상 작업 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 작업 시도 기록 페이지
     */
    @GetMapping(OWN_JOBS + "/{jobId}/attempts")
    ResponseEntity<?> ownAttempts(@PathVariable long jobId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return attempts(null, jobId, beforeId, bearer);
    }

    /**
     * 관리자가 지정한 서비스의 작업을 상태와 커서로 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param status 대상의 상태 값
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 지정 서비스의 작업 페이지
     */
    @GetMapping(ADMIN_JOBS)
    ResponseEntity<?> adminJobs(@PathVariable long serviceId,
            @RequestParam(required = false) String status,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return jobs(serviceId, status, beforeId, bearer);
    }

    /**
     * 운영 권한으로 대상 서비스 작업의 개별 시도를 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param jobId 처리 대상 작업 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 지정 작업의 시도 기록 페이지
     */
    @GetMapping(ADMIN_JOBS + "/{jobId}/attempts")
    ResponseEntity<?> adminAttempts(@PathVariable long serviceId,
            @PathVariable long jobId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return attempts(serviceId, jobId, beforeId, bearer);
    }

    /**
     * 작업의 누적 시도 횟수를 대조해 최종 실패 작업의 재처리를 요청한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param jobId 처리 대상 작업 ID
     * @param body {@code expectedAttempts} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 코어가 반환한 재처리 결과
     */
    @PostMapping(value = ADMIN_JOBS + "/{jobId}/redrive", consumes = "application/json")
    ResponseEntity<?> redrive(@PathVariable long serviceId,
            @PathVariable long jobId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = RedriveRequest.newBuilder().setServiceId(serviceId).setJobId(jobId).setExpectedAttempts(requireLong(body.path("expectedAttempts")));
        return ok(Version.from(rpc(bearer).redriveJob(b.build())));
    }

    /**
     * 수행자·대상·기간 등으로 일반 운영 감사 기록을 조회한다.
     *
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param actorUserId 행위를 수행한 사용자 ID
     * @param targetUserId 감사 행위의 대상 사용자 ID
     * @param serviceId 대상 서비스 ID
     * @param requestId Java 로그와 Rust 작업을 연결하는 요청 추적 ID
     * @param from 조회할 시간 범위의 시작값
     * @param until 조회할 시간 범위의 끝값
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 조건에 맞는 감사 기록 페이지
     */
    @GetMapping(AUDIT)
    ResponseEntity<?> audit(@RequestParam(required = false) Long beforeId,
            @RequestParam(required = false) Long actorUserId,
            @RequestParam(required = false) Long targetUserId,
            @RequestParam(required = false) Long serviceId,
            @RequestParam(required = false) String requestId,
            @RequestParam(required = false) Long from,
            @RequestParam(required = false) Long until,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return auditPage(false, beforeId, actorUserId, targetUserId, serviceId, requestId, from, until, bearer);
    }

    /**
     * 개인정보 열람에 해당하는 감사 기록만 별도로 조회한다.
     *
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param actorUserId 행위를 수행한 사용자 ID
     * @param targetUserId 감사 행위의 대상 사용자 ID
     * @param serviceId 대상 서비스 ID
     * @param requestId Java 로그와 Rust 작업을 연결하는 요청 추적 ID
     * @param from 조회할 시간 범위의 시작값
     * @param until 조회할 시간 범위의 끝값
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 개인정보 접근 감사 페이지
     */
    @GetMapping(PRIVATE_ACCESS)
    ResponseEntity<?> privacyAccess(@RequestParam(required = false) Long beforeId,
            @RequestParam(required = false) Long actorUserId,
            @RequestParam(required = false) Long targetUserId,
            @RequestParam(required = false) Long serviceId,
            @RequestParam(required = false) String requestId,
            @RequestParam(required = false) Long from,
            @RequestParam(required = false) Long until,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return auditPage(true, beforeId, actorUserId, targetUserId, serviceId, requestId, from, until, bearer);
    }

    /**
     * 코어의 작업 대기열과 이벤트 상태, DB 풀 사용량을 읽는다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 코어 운영 지표
     */
    @GetMapping(METRICS)
    ResponseEntity<?> metrics(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).getMetrics(Empty.getDefaultInstance());
        return ok(new MetricView(r.getWaitingJobs(), r.getRunningJobs(), r.getDeadLetterJobs(), r.getWaitingEvents(),
                r.getDeadLetterEvents(), r.getOldestReadyJobAgeSeconds(), r.getPoolSize(), r.getIdleConnections()));
    }

    /**
     * 코어가 직접 검사한 데이터베이스 준비 상태를 전달한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 데이터베이스 준비 여부
     */
    @GetMapping(READY)
    ResponseEntity<?> coreHealth(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return ok(new CoreReadiness(rpc(bearer).coreReadiness(Empty.getDefaultInstance()).getDatabaseReady()));
    }

    /**
     * 서비스와 커서로 플래그 페이지를 요청하고 항목을 HTTP 모델로 변환한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 기능 플래그와 다음 커서
     */
    private ResponseEntity<?> featurePage(long serviceId, Long beforeId, String bearer) {
        var r = rpc(bearer).listFlags(page(serviceId, beforeId));
        return ok(new Page<>(r.getFeaturesList().stream().map(x -> new Feature(x.getId(), x.getCode(), x.getName(), x.getEnabled(), x.getRevision())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    /**
     * 서비스와 상태 등 지정된 필터를 작업 검색 요청에 넣는다.
     *
     * @param serviceId 대상 서비스 ID
     * @param status 대상의 상태 값
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 작업 목록과 다음 커서
     */
    private ResponseEntity<?> jobs(Long serviceId, String status, Long beforeId, String bearer) {
        var b = JobQuery.newBuilder();
        if (serviceId != null) b.setServiceId(serviceId);
        if (status != null) b.setStatus(status);
        if (beforeId != null) b.setBeforeId(beforeId);
        var r = rpc(bearer).listJobs(b.build());
        return ok(new Page<>(r.getJobsList().stream().map(x -> new JobView(x.getId(), x.getType(), x.getStatus(),
                x.getAttempts(), x.getMaxAttempts(), x.getAvailableAt(), x.hasErrorCode() ? x.getErrorCode() : null)).toList(),
                r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    /**
     * 작업 ID 및 선택한 서비스·커서로 실행 시도 이력을 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param jobId 처리 대상 작업 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 작업 시도와 다음 커서
     */
    private ResponseEntity<?> attempts(Long serviceId, long jobId, Long beforeId, String bearer) {
        var b = AttemptQuery.newBuilder().setJobId(jobId);
        if (serviceId != null) b.setServiceId(serviceId);
        if (beforeId != null) b.setBeforeId(beforeId);
        var r = rpc(bearer).listAttempts(b.build());
        return ok(new Page<>(r.getAttemptsList().stream().map(x -> new AttemptView(x.getId(), x.getNumber(),
                x.getStatus(), x.getStartedAt(), x.hasFinishedAt() ? x.getFinishedAt() : null,
                x.hasErrorCode() ? x.getErrorCode() : null)).toList(), r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    /**
     * 개인정보 조회 여부와 지정된 필터만 포함해 감사 기록을 검색한다.
     *
     * @param privacy 개인정보 접근 감사만 조회할지 여부
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param actorUserId 행위를 수행한 사용자 ID
     * @param targetUserId 감사 행위의 대상 사용자 ID
     * @param serviceId 대상 서비스 ID
     * @param requestId Java 로그와 Rust 작업을 연결하는 요청 추적 ID
     * @param from 조회할 시간 범위의 시작값
     * @param until 조회할 시간 범위의 끝값
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 감사 기록과 다음 커서
     */
    private ResponseEntity<?> auditPage(boolean privacy, Long beforeId, Long actorUserId, Long targetUserId,
            Long serviceId, String requestId, Long from, Long until, String bearer) {
        var b = AuditQuery.newBuilder().setPrivacy(privacy);
        if (beforeId != null) b.setBeforeId(beforeId);
        if (actorUserId != null) b.setActorUserId(actorUserId);
        if (targetUserId != null) b.setTargetUserId(targetUserId);
        if (serviceId != null) b.setServiceId(serviceId);
        if (requestId != null) b.setRequestId(requestId);
        if (from != null) b.setFromTime(from);
        if (until != null) b.setUntilTime(until);
        var r = rpc(bearer).searchAudit(b.build());
        return ok(new Page<>(r.getEntriesList().stream().map(x -> new AuditView(x.getId(), x.getActorType(),
                x.hasActorUserId() ? x.getActorUserId() : null, x.hasServiceId() ? x.getServiceId() : null,
                x.getAction(), x.getResult(), x.hasResourceType() ? x.getResourceType() : null,
                x.hasResourceId() ? x.getResourceId() : null, x.hasRequestId() ? x.getRequestId() : null,
                x.getOccurredAt(), x.hasActorServiceAccountId() ? x.getActorServiceAccountId() : null,
                x.hasTargetServiceAccountId() ? x.getTargetServiceAccountId() : null, x.hasPermissionId() ? x.getPermissionId() : null,
                x.hasPreviousStatus() ? x.getPreviousStatus() : null, x.hasNewStatus() ? x.getNewStatus() : null,
                x.hasRevision() ? x.getRevision() : null)).toList(), r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> failure(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.FAILED_PRECONDITION) {
            return ApiError.response(HttpStatus.CONFLICT, "OPERATION_PRECONDITION_FAILED");
        }
        return ApiError.fromGrpc(e, "RESOURCE_NOT_FOUND", "REVISION_CONFLICT");
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalidBody() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
