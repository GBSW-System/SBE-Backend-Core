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

@Component
@Order(Ordered.HIGHEST_PRECEDENCE)
public class RequestIdFilter extends OncePerRequestFilter {
    private static final String MDC_KEY = "request_id";
    private static final Logger log = LoggerFactory.getLogger(RequestIdFilter.class);

    public static String currentId() {
        return MDC.get(MDC_KEY);
    }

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
            // 인증이나 본문 검증에 실패해서 응답에서 ID를 확인할 수 있다.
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
