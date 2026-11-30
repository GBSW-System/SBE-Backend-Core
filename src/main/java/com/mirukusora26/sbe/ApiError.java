package com.mirukusora26.sbe;

import io.grpc.StatusRuntimeException;
import org.slf4j.MDC;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;

public record ApiError(String code, String requestId) {

    static ResponseEntity<ApiError> fromGrpc(StatusRuntimeException e, String notFound, String conflict) {
        // HTTP 상태는 기존 규칙을 유지하고, 클라이언트가 분기할 수 있는 코드를 붙인다.
        return switch (e.getStatus().getCode()) {
            case UNAUTHENTICATED -> ApiError.response(HttpStatus.UNAUTHORIZED, "AUTHENTICATION_REQUIRED");
            case PERMISSION_DENIED -> ApiError.response(HttpStatus.FORBIDDEN, "PERMISSION_DENIED");
            case INVALID_ARGUMENT -> ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
            case NOT_FOUND -> ApiError.response(HttpStatus.NOT_FOUND, notFound);
            case ABORTED -> ApiError.response(HttpStatus.CONFLICT, conflict);
            case RESOURCE_EXHAUSTED -> ApiError.response(HttpStatus.TOO_MANY_REQUESTS, "RESOURCE_EXHAUSTED");
            case UNAVAILABLE -> ApiError.response(HttpStatus.SERVICE_UNAVAILABLE, "UPSTREAM_UNAVAILABLE");
            case DEADLINE_EXCEEDED -> ApiError.response(HttpStatus.GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT");
            default -> ApiError.response(HttpStatus.BAD_GATEWAY, "UPSTREAM_ERROR");
        };
    }

    static ResponseEntity<ApiError> response(HttpStatus status, String code) {
        var response = ResponseEntity.status(status);

        // 401을 받은 클라이언트가 어떤 인증 방식을 써야 하는지 알 수 있게 한다.
        if (status == HttpStatus.UNAUTHORIZED) {
            response.header(HttpHeaders.WWW_AUTHENTICATE, "Bearer");
        }

        // RequestIdFilter가 응답 헤더와 MDC에 넣어 둔 같은 ID를 사용한다.
        return response.body(new ApiError(code, MDC.get(RequestIdFilter.MDC_KEY)));
    }
}
