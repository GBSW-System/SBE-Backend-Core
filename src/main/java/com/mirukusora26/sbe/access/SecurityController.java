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

@RestController
class SecurityController {
    private static final String USER_ROLE = "/admin/users/{userId}/roles/{roleId}";
    private static final String USER_PERMISSION = "/admin/users/{userId}/permissions/{permissionId}";
    private static final int MAX_LOGIN_BODY_BYTES = 16 * 1024;

    private final SecurityClient client;
    private final JsonMapper json;

    SecurityController(SecurityClient client, JsonMapper json) {
        this.client = client;
        this.json = json;
    }

    // MVC가 응답을 디버그 로그에 출력해도 실제 토큰이 문자열로 노출되지 않는다.
    record SessionToken(String accessToken, long expiresAtUnixSeconds) {
        @Override
        public String toString() {
            return "SessionToken[redacted]";
        }
    }

    @PostMapping(value = "/auth/login", consumes = "application/json")
    ResponseEntity<?> login(HttpServletRequest request) throws IOException {
        // 비밀번호를 포함하는 요청은 MVC 본문 로깅과 파싱 오류 메시지를 거치지 않게 읽는다.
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

        var result = client.login(loginId, secret);
        return ResponseEntity.ok().cacheControl(CacheControl.noStore())
                .body(new SessionToken(result.getAccessToken(), result.getExpiresAtUnixSeconds()));
    }

    @PostMapping("/auth/logout")
    ResponseEntity<Void> logout(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.logout(bearer);
        return ResponseEntity.noContent().build();
    }

    @PutMapping(USER_ROLE)
    ResponseEntity<Void> assignRole(@PathVariable long userId, @PathVariable long roleId,
            @RequestParam(required = false) Long expiresAtUnixSeconds,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.setRole(userId, roleId, true, expiresAtUnixSeconds, bearer);
        return ResponseEntity.noContent().build();
    }

    @DeleteMapping(USER_ROLE)
    ResponseEntity<Void> revokeRole(@PathVariable long userId, @PathVariable long roleId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.setRole(userId, roleId, false, null, bearer);
        return ResponseEntity.noContent().build();
    }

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

    @DeleteMapping(USER_PERMISSION)
    ResponseEntity<Void> clearPermission(@PathVariable long userId, @PathVariable long permissionId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        // 재정의를 제거하면 현재 역할의 권한 판정이 다시 적용된다.
        client.setPermission(userId, permissionId, PermissionOverride.PERMISSION_OVERRIDE_CLEAR, null, bearer);
        return ResponseEntity.noContent().build();
    }

    @GetMapping("/admin/access/audit")
    ResponseEntity<ObjectNode> listAudit(@RequestParam(required = false) Long userId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var result = client.listAudit(userId, beforeId, bearer);
        var body = json.createObjectNode();
        var entries = body.putArray("entries");
        for (var entry : result.getEntriesList()) {
            entries.addObject()
                    .put("id", entry.getId())
                    .put("actorUserId", entry.getActorUserId())
                    .put("userId", entry.getUserId())
                    .put("action", entry.getAction())
                    .put("resourceType", entry.getResourceType())
                    .put("resourceId", entry.getResourceId())
                    .put("requestId", entry.getRequestId())
                    .put("occurredAtUnixSeconds", entry.getOccurredAtUnixSeconds());
        }
        if (result.hasNextBeforeId()) {
            body.put("nextBeforeId", result.getNextBeforeId());
        }
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.FAILED_PRECONDITION) {
            return ApiError.response(HttpStatus.CONFLICT, "ACCESS_TARGET_INACTIVE");
        }
        return ApiError.fromGrpc(e, "ACCESS_TARGET_NOT_FOUND", "ACCESS_CONFLICT");
    }

    @ExceptionHandler(HttpMessageNotReadableException.class)
    ResponseEntity<ApiError> invalidBody() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_REQUEST_BODY");
    }

    @ExceptionHandler(MethodArgumentTypeMismatchException.class)
    ResponseEntity<ApiError> invalidParameter() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
