package com.mirukusora26.sbe.access;

import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.security.v1.PermissionOverride;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import jakarta.servlet.http.HttpServletRequest;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.core.JacksonException;
import tools.jackson.databind.DeserializationFeature;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import java.io.IOException;
import java.nio.charset.StandardCharsets;

/** 로그인과 세션 폐기, 사용자별 역할·권한 재정의 및 감사 조회의 HTTP 계약을 담당한다. */
@RestController
class SecurityController {
    /** 특정 사용자에 대한 단일 역할 부여·회수 경로. */
    private static final String USER_ROLE = "/admin/users/{userId}/roles/{roleId}";
    /** 특정 사용자에게 직접 지정한 권한 효과를 변경하는 경로. */
    private static final String USER_PERMISSION = "/admin/users/{userId}/permissions/{permissionId}";
    /** 로그인 요청에서 메모리에 읽어 들일 본문의 최대 바이트 수다. */
    private static final int MAX_LOGIN_BODY_BYTES = 16 * 1024;

    /** HTTP 입력을 코어 도메인 RPC로 전달하는 클라이언트다. */
    private final SecurityClient client;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    /**
     * HTTP 요청 처리에 사용할 도메인 클라이언트와 JSON 매퍼를 연결한다.
     *
     * @param client 이 도메인의 Rust RPC를 호출할 클라이언트
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    SecurityController(SecurityClient client, JsonMapper json) {
        this.client = client;
        this.json = json;
    }

    // MVC가 응답을 디버그 로그에 출력해도 실제 토큰이 문자열로 노출되지 않는다.
    /**
     * 로그인 직후 전달하는 세션 자격 증명과 만료 시각이다.
     *
     * @param accessToken 호출 시 Bearer 헤더에 넣을 원본 토큰
     * @param expiresAtUnixSeconds 유효기간이 끝나는 시각
     */
    record SessionToken(String accessToken, long expiresAtUnixSeconds) {
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override
        public String toString() {
            return "SessionToken[redacted]";
        }
    }

    /**
     * 제한된 크기의 JSON에서 자격 증명을 읽어 로그인하고 세션을 발급한다.
     *
     * @param request 로그인 JSON을 읽을 원본 HTTP 요청
     * @return 캐시 저장을 금지한 로그인 결과 또는 입력 오류
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @PostMapping(value = "/auth/login", consumes = "application/json")
    ResponseEntity<?> login(HttpServletRequest request) throws IOException {
        // 비밀번호를 포함하는 요청은 MVC 본문 로깅과 파싱 오류 메시지를 거치지 않게 읽는다.
        // 상한보다 한 바이트 더 읽으면 전체 본문을 보관하지 않고도 크기 초과를 판별할 수 있다.
        byte[] bytes = request.getInputStream().readNBytes(MAX_LOGIN_BODY_BYTES + 1);
        if (bytes.length > MAX_LOGIN_BODY_BYTES) {
            return ApiError.response(HttpStatus.CONTENT_TOO_LARGE, "LOGIN_BODY_TOO_LARGE");
        }

        JsonNode body;
        try {
            body = json.reader().with(DeserializationFeature.FAIL_ON_TRAILING_TOKENS).readTree(bytes);
        } catch (JacksonException ignored) {
            return invalidBody();
        }
        if (body == null || !body.isObject()) {
            return invalidBody();
        }
        var id = body.path("loginId");
        var password = body.path("password");
        if (!id.isString() || !password.isString()) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
        }
        String loginId = id.stringValue();
        String secret = password.stringValue();
        if (loginId.isBlank() || loginId.indexOf(0) >= 0
                || loginId.codePointCount(0, loginId.length()) > 100
                || secret.isEmpty() || secret.getBytes(StandardCharsets.UTF_8).length > 1024) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
        }

        var result = client.login(loginId, secret, request.getRemoteAddr());
        return ResponseEntity.ok().cacheControl(CacheControl.noStore())
                .body(new SessionToken(result.getAccessToken(), result.getExpiresAtUnixSeconds()));
    }

    /**
     * 요청을 보낸 세션을 폐기한다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @PostMapping("/auth/logout")
    ResponseEntity<Void> logout(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.logout(bearer);
        return ResponseEntity.noContent().build();
    }

    /**
     * 대상 사용자에게 역할을 부여하고 지정된 경우 만료 시각도 설정한다.
     *
     * @param userId 대상 사용자 ID
     * @param roleId 대상 역할 ID
     * @param expiresAtUnixSeconds 유효기간이 끝나는 시각
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @PutMapping(USER_ROLE)
    ResponseEntity<Void> assignRole(@PathVariable long userId, @PathVariable long roleId,
            @RequestParam(required = false) Long expiresAtUnixSeconds,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.setRole(userId, roleId, true, expiresAtUnixSeconds, bearer);
        return ResponseEntity.noContent().build();
    }

    /**
     * 대상 사용자에게 부여된 특정 역할을 회수한다.
     *
     * @param userId 대상 사용자 ID
     * @param roleId 대상 역할 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @DeleteMapping(USER_ROLE)
    ResponseEntity<Void> revokeRole(@PathVariable long userId, @PathVariable long roleId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.setRole(userId, roleId, false, null, bearer);
        return ResponseEntity.noContent().build();
    }

    /**
     * 사용자에 대한 권한 효과와 선택한 만료 시각을 설정한다.
     *
     * @param userId 대상 사용자 ID
     * @param permissionId 대상 권한 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @param body {@code effect}, {@code expiresAtUnixSeconds} 값을 읽을 JSON 본문
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @PutMapping(value = USER_PERMISSION, consumes = "application/json")
    ResponseEntity<?> setPermission(@PathVariable long userId, @PathVariable long permissionId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer,
            @RequestBody ObjectNode body) {
        var effect = switch (body.path("effect").asString("")) {
            case "ALLOW" -> PermissionOverride.PERMISSION_OVERRIDE_ALLOW;
            case "DENY" -> PermissionOverride.PERMISSION_OVERRIDE_DENY;
            default -> null;
        };
        if (effect == null) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_PERMISSION_EFFECT");
        }
        var expiry = body.get("expiresAtUnixSeconds");
        if (expiry != null && (!expiry.isIntegralNumber() || !expiry.canConvertToLong())) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
        }
        client.setPermission(userId, permissionId, effect, expiry == null ? null : expiry.longValue(), bearer);
        return ResponseEntity.noContent().build();
    }

    /**
     * 사용자에게 직접 지정한 권한 재정의를 제거한다.
     *
     * @param userId 대상 사용자 ID
     * @param permissionId 대상 권한 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @DeleteMapping(USER_PERMISSION)
    ResponseEntity<Void> clearPermission(@PathVariable long userId, @PathVariable long permissionId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        // 재정의를 제거하면 현재 역할의 권한 판정이 다시 적용된다.
        client.setPermission(userId, permissionId, PermissionOverride.PERMISSION_OVERRIDE_CLEAR, null, bearer);
        return ResponseEntity.noContent().build();
    }

    /**
     * 특정 사용자의 권한 변경 감사 기록을 ID 역순으로 조회한다.
     *
     * @param userId 대상 사용자 ID
     * @param beforeId 이 ID보다 앞선 기록을 조회하기 위한 커서
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 감사 항목과 다음 페이지의 커서
     */
    @GetMapping("/admin/access/audit")
    ResponseEntity<ObjectNode> listAudit(@RequestParam(required = false) Long userId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var result = client.listAudit(userId, beforeId, bearer);
        var body = json.createObjectNode();
        var entries = body.putArray("entries");
        for (var entry : result.getEntriesList()) {
            var item = entries.addObject()
                    .put("id", entry.getId())
                    .put("actorUserId", entry.getActorUserId())
                    .put("userId", entry.getUserId())
                    .put("action", entry.getAction())
                    .put("resourceType", entry.getResourceType())
                    .put("resourceId", entry.getResourceId())
                    .put("requestId", entry.getRequestId())
                    .put("occurredAtUnixSeconds", entry.getOccurredAtUnixSeconds());
            if (entry.hasExpiresAtUnixSeconds()) item.put("expiresAtUnixSeconds", entry.getExpiresAtUnixSeconds());
        }
        if (result.hasNextBeforeId()) {
            body.put("nextBeforeId", result.getNextBeforeId());
        }
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.FAILED_PRECONDITION) {
            return ApiError.response(HttpStatus.CONFLICT, "ACCESS_TARGET_INACTIVE");
        }
        return ApiError.fromGrpc(e, "ACCESS_TARGET_NOT_FOUND", "ACCESS_CONFLICT");
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler(HttpMessageNotReadableException.class)
    ResponseEntity<ApiError> invalidBody() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_REQUEST_BODY");
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler(MethodArgumentTypeMismatchException.class)
    ResponseEntity<ApiError> invalidParameter() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
