package com.mirukusora26.sbe.configuration;

import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.registry.v1.GetServiceConfigurationResponse;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.web.bind.annotation.*;
import tools.jackson.core.JacksonException;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

/** 서비스 설정의 조회, 리비전 목록, 동시 수정 검증과 과거 값 복원을 HTTP로 제공한다. */
@RestController
public class ServiceConfigurationController {

    /** HTTP 입력을 코어 도메인 RPC로 전달하는 클라이언트다. */
    private final ServiceConfigurationClient client;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    // Spring이 기존 gRPC 클라이언트와 JSON 변환기를 주입한다.
    /**
     * HTTP 요청 처리에 사용할 도메인 클라이언트와 JSON 매퍼를 연결한다.
     *
     * @param client 이 도메인의 Rust RPC를 호출할 클라이언트
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    public ServiceConfigurationController(ServiceConfigurationClient client, JsonMapper json) {
        this.client = client;
        this.json = json;
    }

    /**
     * 지정한 서비스의 현재 설정과 버전을 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 현재 설정 및 리비전
     */
    @GetMapping("/services/{id}/configuration")
    public ResponseEntity<?> getConfiguration(
            @PathVariable("id") long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false)
            String authorization) {
        return configurationResponse(client.getConfiguration(serviceId, authorization));
    }

    /**
     * 서비스 설정의 이력 번호를 커서 단위로 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param beforeRevision 이 리비전보다 이전의 기록을 읽기 위한 커서
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 리비전 목록과 다음 커서
     */
    @GetMapping("/services/{id}/configuration/revisions")
    public ResponseEntity<ObjectNode> listConfigurationRevisions(
            @PathVariable("id") long serviceId,
            @RequestParam(name = "beforeRevision", required = false) Long beforeRevision,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false)
            String authorization) {
        var page = client.listConfigurationRevisions(serviceId, beforeRevision, authorization);
        var body = json.createObjectNode();

        // 결과가 없어도 응답에는 "revisions": []가 들어간다.
        var revisions = body.putArray("revisions");
        for (long revision : page.getRevisionsList()) {
            revisions.add(revision);
        }

        // 마지막 페이지에서는 nextBeforeRevision 필드를 생략한다.
        if (page.hasNextBeforeRevision()) {
            body.put("nextBeforeRevision", page.getNextBeforeRevision());
        }

        return ResponseEntity.ok(body);
    }

    /**
     * 이력 번호에 해당하는 서비스 설정을 읽는다.
     *
     * @param serviceId 대상 서비스 ID
     * @param revision 데이터의 변경 버전
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 해당 시점의 설정과 리비전
     */
    @GetMapping("/services/{id}/configuration/revisions/{revision}")
    public ResponseEntity<?> getConfigurationAtRevision(
            @PathVariable("id") long serviceId,
            @PathVariable("revision") long revision,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false)
            String authorization) {
        try {
            var result = client.getConfigurationAtRevision(serviceId, revision, authorization);
            return configurationResponse(result);
        } catch (StatusRuntimeException e) {
            // 이 RPC에서 NOT_FOUND는 요청한 리비전이 없다는 뜻이다.
            if (e.getStatus().getCode() == Status.Code.NOT_FOUND) {
                return ApiError.response(HttpStatus.NOT_FOUND, "REVISION_NOT_FOUND");
            }
            // 인증 실패, 권한 부족, 시간 초과 등은 기존 공통 처리기로 보낸다.
            throw e;
        }
    }

    /**
     * 코어의 설정 JSON을 파싱해 설정 부재와 명시적인 JSON null을 구분한다.
     *
     * @param result 코어가 반환한 RPC 응답
     * @return 리비전과 제공된 경우 설정을 포함하는 응답
     */
    private ResponseEntity<?> configurationResponse(GetServiceConfigurationResponse result) {
        var body = json.createObjectNode();
        body.put("configurationRevision", result.getConfigurationRevision());

        try {
            // SQL NULL이면 필드를 생략하고, JSON 값은 원래 타입으로 돌려준다.
            if (result.hasConfigurationJson()) {
                body.set("configuration", json.readTree(result.getConfigurationJson()));
            }
            return ResponseEntity.ok(body);
        } catch (JacksonException e) {
            return ApiError.response(HttpStatus.BAD_GATEWAY, "INVALID_UPSTREAM_RESPONSE");
        }
    }

    /**
     * 설정 조회·수정 중 발생한 gRPC 오류를 공개 오류 코드로 변환한다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return HTTP 상태와 추적 ID를 담은 오류 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    public ResponseEntity<ApiError> handleGrpcError(StatusRuntimeException e) {
        return ApiError.fromGrpc(e, "SERVICE_NOT_FOUND", "REVISION_CONFLICT");
    }

    /**
     * 해석할 수 없는 설정 요청 본문을 잘못된 입력으로 처리한다.
     *
     * @return 본문 형식 오류에 대한 HTTP 400 응답
     */
    @ExceptionHandler(HttpMessageNotReadableException.class)
    public ResponseEntity<ApiError> handleUnreadableBody() {
        // JSON을 읽을 수 없으면 컨트롤러 메서드에 진입하기 전에 여기로 온다.
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_REQUEST_BODY");
    }

    // expectedRevision은 호출자가 마지막으로 본 현재 리비전이며, 최초 값 0도 유효하다.
    /**
     * 기대 리비전이 64비트 범위의 음이 아닌 정수인지 확인한다.
     *
     * @param value 검사하거나 변환할 JSON 값
     * @return 동시 수정 검사에 사용할 수 있으면 true
     */
    private static boolean isValidExpectedRevision(JsonNode value) {
        return value != null && value.isIntegralNumber()
                && value.canConvertToLong() && value.longValue() >= 0;
    }

    /**
     * 원본 리비전의 설정을 복원하기 전에 요청자가 알고 있는 현재 리비전을 확인한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param sourceRevision 현재 설정으로 복원할 과거 리비전
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @param body {@code expectedRevision} 값을 읽을 JSON 본문
     * @return 새 설정 리비전 또는 형식 오류
     */
    @PostMapping(value = "/services/{id}/configuration/revisions/{revision}/restore",
            consumes = "application/json")
    public ResponseEntity<?> restoreConfiguration(
            @PathVariable("id") long serviceId,
            @PathVariable("revision") long sourceRevision,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String authorization,
            @RequestBody ObjectNode body) {
        var expected = body.get("expectedRevision");
        if (!isValidExpectedRevision(expected)) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_EXPECTED_REVISION");
        }

        try {
            long saved = client.restoreConfiguration(
                    serviceId, expected.longValue(), sourceRevision, authorization);
            return ResponseEntity.ok(json.createObjectNode().put("configurationRevision", saved));
        } catch (StatusRuntimeException e) {
            // Rust는 서비스 또는 원본 리비전을 찾지 못한 경우 모두 NOT_FOUND를 반환한다.
            if (e.getStatus().getCode() == Status.Code.NOT_FOUND) {
                return ApiError.response(HttpStatus.NOT_FOUND, "RESTORE_TARGET_NOT_FOUND");
            }
            throw e;
        }
    }

    /**
     * 설정 필드의 유무와 기대 리비전을 검사한 뒤 설정 변경을 요청한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @param body {@code expectedRevision}, {@code configuration} 값을 읽을 JSON 본문
     * @return 저장 결과 리비전 또는 입력 오류
     */
    @PutMapping(value = "/services/{id}/configuration", consumes = "application/json")
    public ResponseEntity<?> updateConfiguration(
            @PathVariable("id") long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false)
            String authorization,
            @RequestBody ObjectNode body) {

        var revision = body.get("expectedRevision");
        if (!isValidExpectedRevision(revision)) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_EXPECTED_REVISION");
        }

        // configuration 필드가 빠지면 get()은 Java null을 반환한다.
        // 명시적으로 보낸 {"configuration": null}은 JSON 값이므로 저장할 수 있다.
        var configuration = body.get("configuration");
        if (configuration == null) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "MISSING_CONFIGURATION");
        }

        // gRPC는 설정을 JSON 문자열로 받는다.
        // toString()은 객체, 배열, 문자열, null을 각각 올바른 JSON으로 직렬화한다.
        long savedRevision = client.updateConfiguration(
                serviceId,
                revision.longValue(),
                configuration.toString(),
                authorization
        );

        // PostgreSQL에 실제로 저장된 새 리비전을 돌려준다.
        var response = json.createObjectNode();
        response.put("configurationRevision", savedRevision);
        return ResponseEntity.ok(response);
    }
}
