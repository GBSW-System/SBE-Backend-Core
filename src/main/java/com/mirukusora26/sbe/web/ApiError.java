package com.mirukusora26.sbe.web;

import io.grpc.StatusRuntimeException;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;

/**
 * HTTP 오류 응답에 공개할 오류 코드와 로그 추적용 요청 ID를 담는다.
 *
 * @param code 클라이언트가 오류 종류를 식별하는 공개 코드
 * @param requestId Java 로그와 Rust 작업을 연결하는 요청 추적 ID
 */
public record ApiError(String code, String requestId) {

    /**
     * gRPC 상태를 HTTP 상태로 변환하고 대상 부재와 리비전 충돌에는 호출 도메인의 코드를 붙인다.
     *
     * @param e Rust 호출에서 전달된 상태 예외
     * @param notFound gRPC NOT_FOUND에 사용할 도메인 오류 코드
     * @param conflict gRPC ABORTED에 사용할 도메인 오류 코드
     * @return HTTP 상태와 요청 ID가 포함된 오류
     */
    public static ResponseEntity<ApiError> fromGrpc(StatusRuntimeException e, String notFound, String conflict) {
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

    /**
     * 오류 코드와 현재 요청 ID를 묶고 인증이 필요하면 Bearer 인증 헤더를 추가한다.
     *
     * @param status 클라이언트에 전달할 HTTP 상태
     * @param code 클라이언트가 오류 종류를 식별하는 공개 코드
     * @return 호출자가 해석할 공통 오류 응답
     */
    public static ResponseEntity<ApiError> response(HttpStatus status, String code) {
        var response = ResponseEntity.status(status);

        // 401을 받은 클라이언트가 어떤 인증 방식을 써야 하는지 알 수 있게 한다.
        if (status == HttpStatus.UNAUTHORIZED) {
            response.header(HttpHeaders.WWW_AUTHENTICATE, "Bearer");
        }

        // RequestIdFilter가 응답 헤더와 MDC에 넣어 둔 같은 ID를 사용한다.
        return response.body(new ApiError(code, RequestIdFilter.currentId()));
    }
}
