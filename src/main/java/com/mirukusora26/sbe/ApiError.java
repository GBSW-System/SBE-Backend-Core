package com.mirukusora26.sbe;

import org.slf4j.MDC;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;

public record ApiError(String code, String requestId) {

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
