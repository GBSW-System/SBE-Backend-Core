package com.mirukusora26.sbe.registry;

import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.services.v1.*;
import io.grpc.StatusRuntimeException;
import org.springframework.http.*;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import java.util.List;

/** 학교 서비스 등록부터 활성화와 전용 계정 발급까지 레지스트리의 HTTP 진입점을 제공한다. */
@RestController
public class SchoolServiceController {
    /** 학교 서비스 등록과 조회의 공통 경로. */
    private static final String REGISTRY = "/admin/services";
    /** 등록된 서비스의 활성 상태를 변경하는 경로. */
    private static final String STATUS = REGISTRY + "/{id}/status";
    /** 학교 서비스에 전용 계정을 발급하거나 폐기하는 경로. */
    private static final String ACCOUNTS = REGISTRY + "/{id}/accounts";
    /** 서비스 계정이 자기 서비스의 설정을 요청하는 경로. */
    private static final String OWN_CONFIGURATION = "/service-account/configuration";
    /** HTTP 입력을 코어 도메인 RPC로 전달하는 클라이언트다. */
    private final SchoolServiceClient client;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    /**
     * HTTP 요청 처리에 사용할 도메인 클라이언트와 JSON 매퍼를 연결한다.
     *
     * @param client 이 도메인의 Rust RPC를 호출할 클라이언트
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    SchoolServiceController(SchoolServiceClient client, JsonMapper json) {
        this.client = client;
        this.json = json;
    }

    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                paths.matcher(HttpMethod.POST, REGISTRY), paths.matcher(HttpMethod.PUT, STATUS),
                paths.matcher(HttpMethod.POST, ACCOUNTS), paths.matcher(HttpMethod.DELETE, ACCOUNTS + "/{accountId}")
        };
    }

    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(HttpMethod.GET, REGISTRY + "/{id}"),
                paths.matcher(HttpMethod.GET, OWN_CONFIGURATION)};
    }

    /**
     * 서비스 등록 상태와 필수 의존 서비스 ID를 함께 담는 요약 정보다.
     *
     * @param id 학교 서비스 레지스트리의 ID
     * @param code 대상을 구분하는 코드
     * @param name 표시 이름
     * @param status 대상의 상태 값
     * @param revision 데이터의 변경 버전
     * @param requiredServiceIds 활성화에 필요한 의존 서비스 ID 목록
     */
    record Summary(long id, String code, String name, String status, long revision, List<Long> requiredServiceIds) {
        /**
         * 코어 응답에서 HTTP로 공개할 서비스 요약 필드를 옮긴다.
         *
         * @param result 코어가 반환한 RPC 응답
         * @return 서비스 요약을 담은 HTTP 응답 모델
         */
        static Summary from(ServiceInfo result) {
            return new Summary(result.getId(), result.getCode(), result.getName(), result.getStatus(),
                    result.getRevision(), result.getRequiredServiceIdsList());
        }
    }

    /**
     * 서비스 계정을 최초 발급할 때 한 번 전달하는 계정 ID와 원본 토큰이다.
     *
     * @param accountId 서비스 계정 ID
     * @param accessToken 호출 시 Bearer 헤더에 넣을 원본 토큰
     */
    record Credential(long accountId, String accessToken) {
        // 응답 로깅에 평문 자격 증명이 남지 않게 한다.
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override public String toString() { return "Credential[redacted]"; }
    }

    /**
     * 서비스 코드·이름과 선택한 의존 서비스들을 검사해 등록한다.
     *
     * @param body {@code code}, {@code name}, {@code requiredServiceIds} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 등록된 서비스 요약을 담은 HTTP 201 응답
     */
    @PostMapping(value = REGISTRY, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<?> register(@RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var code = body.get("code");
        var name = body.get("name");
        if (code == null || !code.isString() || name == null || !name.isString()) return invalid();
        var request = RegisterServiceRequest.newBuilder().setCode(code.stringValue()).setName(name.stringValue());
        var required = body.get("requiredServiceIds");
        if (required != null) {
            if (!required.isArray() || required.size() > 64) return invalid();
            for (var id : required) {
                if (!isLong(id) || id.longValue() <= 0) return invalid();
                request.addRequiredServiceIds(id.longValue());
            }
        }
        return ResponseEntity.status(HttpStatus.CREATED).body(Summary.from(client.register(request.build(), bearer)));
    }

    /**
     * 서비스 ID로 레지스트리에 등록된 상태를 읽는다.
     *
     * @param id 학교 서비스 레지스트리의 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 지정한 서비스의 요약
     */
    @GetMapping(REGISTRY + "/{id}")
    Summary get(@PathVariable long id,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return Summary.from(client.get(id, bearer));
    }

    /**
     * 클라이언트의 기대 리비전을 확인해 서비스 활성화 또는 비활성화를 요청한다.
     *
     * @param id 학교 서비스 레지스트리의 ID
     * @param body {@code expectedRevision}, {@code active} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 상태 변경 후 서비스 요약
     */
    @PutMapping(value = STATUS, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<?> status(@PathVariable long id, @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var expected = body.get("expectedRevision");
        var active = body.get("active");
        if (!isLong(expected) || expected.longValue() < 0 || active == null || !active.isBoolean()) return invalid();
        var request = SetServiceStatusRequest.newBuilder().setId(id).setActive(active.booleanValue())
                .setExpectedRevision(expected.longValue()).build();
        return ResponseEntity.ok(Summary.from(client.status(request, bearer)));
    }

    /**
     * 서비스에 속한 전용 계정을 요청한 작업 범위로 발급한다.
     *
     * @param id 대상 리소스 ID
     * @param body {@code name}, {@code scopes} 값을 읽을 JSON 본문
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 캐시에 저장하지 않는 새 계정 ID와 서비스 토큰
     */
    @PostMapping(value = ACCOUNTS, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<?> issue(@PathVariable long id, @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var name = body.get("name");
        var scopes = body.get("scopes");
        if (name == null || !name.isString() || scopes == null || !scopes.isArray()
                || scopes.isEmpty() || scopes.size() > 64) return invalid();
        var request = IssueServiceAccountRequest.newBuilder().setServiceId(id).setName(name.stringValue());
        for (var scope : scopes) {
            if (!scope.isString()) return invalid();
            request.addScopes(scope.stringValue());
        }
        var result = client.issue(request.build(), bearer);
        return ResponseEntity.status(HttpStatus.CREATED).cacheControl(CacheControl.noStore())
                .body(new Credential(result.getAccountId(), result.getAccessToken()));
    }

    /**
     * 경로가 지정한 서비스의 계정을 폐기한다.
     *
     * @param id 대상 리소스 ID
     * @param accountId 서비스 계정 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @DeleteMapping(ACCOUNTS + "/{accountId}")
    ResponseEntity<Void> revoke(@PathVariable long id, @PathVariable long accountId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.revoke(id, accountId, bearer);
        return ResponseEntity.noContent().build();
    }

    /**
     * 요청자가 제시한 서비스 토큰으로 소유 서비스의 현재 설정을 조회한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스 ID, 설정 리비전 및 제공된 설정
     */
    @GetMapping(OWN_CONFIGURATION)
    ResponseEntity<ObjectNode> own(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var value = client.ownConfiguration(bearer);
        var body = json.createObjectNode().put("serviceId", value.getServiceId())
                .put("configurationRevision", value.getConfigurationRevision());
        if (value.hasConfigurationJson()) body.set("configuration", json.readTree(value.getConfigurationJson()));
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    /**
     * JSON 숫자가 long으로 표현 가능한 정수인지 확인한다.
     *
     * @param node 검사하거나 변환할 JSON 값
     * @return 정수이고 범위에 맞으면 true
     */
    private static boolean isLong(JsonNode node) {
        return node != null && node.isIntegralNumber() && node.canConvertToLong();
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalid() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }

    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException e) {
        return switch (e.getStatus().getCode()) {
            case ALREADY_EXISTS -> ApiError.response(HttpStatus.CONFLICT, "SERVICE_ALREADY_EXISTS");
            case FAILED_PRECONDITION -> ApiError.response(HttpStatus.CONFLICT, "SERVICE_STATE_CONFLICT");
            default -> ApiError.fromGrpc(e, "SERVICE_RESOURCE_NOT_FOUND", "REVISION_CONFLICT");
        };
    }
}
