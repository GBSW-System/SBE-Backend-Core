package com.mirukusora26.sbe;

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

@RestController
public class ServiceConfigurationController {

    private final ServiceConfigurationClient client;
    private final JsonMapper json;

    // Spring이 기존 gRPC 클라이언트와 JSON 변환기를 주입한다.
    public ServiceConfigurationController(ServiceConfigurationClient client, JsonMapper json) {
        this.client = client;
        this.json = json;
    }

    @GetMapping("/services/{id}/configuration")
    public ResponseEntity<?> getConfiguration(
            @PathVariable("id") long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false)
            String authorization) {
        return configurationResponse(client.getConfiguration(serviceId, authorization));
    }

    @GetMapping("/services/{id}/configuration/revisions")
    public ResponseEntity<ObjectNode> listConfigurationRevisions(
            @PathVariable("id") long serviceId,
            @RequestParam(name = "beforeRevision", required = false) Long beforeRevision,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false)
            String authorization) {
        var page = client.listConfigurationRevisions(serviceId, beforeRevision, authorization);
        var body = json.createObjectNode();

        // 결과가 앖어도 응답에는 "revisions": []가 들어간다.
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

    @ExceptionHandler(StatusRuntimeException.class)
    public ResponseEntity<ApiError> handleGrpcError(StatusRuntimeException e) {
        // HTTP 상태는 기존 규칙을 유지하고, 클라이언트가 분기할 수 있는 코드를 붙인다.
        return switch (e.getStatus().getCode()) {
            case UNAUTHENTICATED -> ApiError.response(HttpStatus.UNAUTHORIZED, "AUTHENTICATION_REQUIRED");
            case PERMISSION_DENIED -> ApiError.response(HttpStatus.FORBIDDEN, "PERMISSION_DENIED");
            case INVALID_ARGUMENT -> ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
            case NOT_FOUND -> ApiError.response(HttpStatus.NOT_FOUND, "SERVICE_NOT_FOUND");
            case ABORTED -> ApiError.response(HttpStatus.CONFLICT, "REVISION_CONFLICT");
            case UNAVAILABLE -> ApiError.response(HttpStatus.SERVICE_UNAVAILABLE, "UPSTREAM_UNAVAILABLE");
            case DEADLINE_EXCEEDED -> ApiError.response(HttpStatus.GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT");
            default -> ApiError.response(HttpStatus.BAD_GATEWAY, "UPSTREAM_ERROR");
        };
    }

    @ExceptionHandler(HttpMessageNotReadableException.class)
    public ResponseEntity<ApiError> handleUnreadableBody() {
        // JSON을 읽을 수 없으면 컨트롤러 메서드에 진입하기 전에 여기로 온다.
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_REQUEST_BODY");
    }

    // expectedRevision은 호출자가 마지막으로 본 현재 리비전이며, 최초 값 0도 유효하다.
    private static boolean isValidExpectedRevision(JsonNode value) {
        return value != null && value.isIntegralNumber()
                && value.canConvertToLong() && value.longValue() >= 0;
    }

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

        // 빌드가 빠지만 Java null이다.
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
