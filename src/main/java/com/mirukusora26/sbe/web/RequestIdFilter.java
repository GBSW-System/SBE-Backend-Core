package com.mirukusora26.sbe.web;


import jakarta.servlet.FilterChain;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;
import org.slf4j.MDC;
import org.springframework.core.Ordered;
import org.springframework.core.annotation.Order;
import org.springframework.stereotype.Component;
import org.springframework.web.filter.OncePerRequestFilter;

import java.io.IOException;
import java.util.UUID;

/** HTTP 요청마다 추적 ID를 발급해 응답, 로그, 후속 gRPC 호출을 연결한다. */
@Component
@Order(Ordered.HIGHEST_PRECEDENCE)
public class RequestIdFilter extends OncePerRequestFilter {
    /** 같은 요청에서 작성된 로그를 연결하는 MDC 키다. */
    private static final String MDC_KEY = "request_id";
    /** HTTP 메서드와 게이트웨이가 발급한 요청 ID를 함께 기록한다. */
    private static final Logger log = LoggerFactory.getLogger(RequestIdFilter.class);

    /**
     * 현재 처리 스레드의 로그 컨텍스트에서 요청 ID를 꺼낸다.
     *
     * @return 현재 요청 ID 또는 컨텍스트에 값이 없으면 null
     */
    public static String currentId() {
        return MDC.get(MDC_KEY);
    }

    /**
     * 새 UUID를 응답 헤더와 로그 컨텍스트에 등록하고 요청 종료 후 이전 컨텍스트를 복구한다.
     *
     * @param req 추적 ID를 발급할 HTTP 요청
     * @param res 추적 헤더를 기록할 HTTP 응답
     * @param chain 다음 필터와 서블릿으로 요청을 넘기는 체인
     * @throws ServletException 다음 필터나 서블릿에서 요청 처리를 완료할 수 없는 경우
     * @throws IOException HTTP 요청 또는 응답 스트림을 처리할 수 없는 경우
     */
    @Override
    protected void doFilterInternal(
            HttpServletRequest req,
            HttpServletResponse res,
            FilterChain chain
    ) throws ServletException, IOException {
        String reqId = UUID.randomUUID().toString();

        // MDC는 현재 스레드에서 처리 중인 요청의 로그 정보를 보관한다.
        String previousId = MDC.get(MDC_KEY);
        MDC.put(MDC_KEY, reqId);

        try {
            // 인증이나 본문 검증이 실패해도 응답 헤더에는 같은 요청 ID가 남는다.
            res.setHeader("X-Request-ID", reqId);
            log.info("request-id={} method={}", reqId, req.getMethod());
            chain.doFilter(req, res);
        } finally {
            // 다음 요청이 같은 스레드를 재사용할 수 있으므로, 원래 상태로 되돌린다.
            if (previousId == null) {
                MDC.remove(MDC_KEY);
            } else {
                MDC.put(MDC_KEY, previousId);
            }
        }
    }
}
