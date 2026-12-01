package com.mirukusora26.sbe.web;

import jakarta.servlet.FilterChain;
import jakarta.servlet.ReadListener;
import jakarta.servlet.ServletException;
import jakarta.servlet.ServletInputStream;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletRequestWrapper;
import jakarta.servlet.http.HttpServletResponse;
import org.springframework.core.Ordered;
import org.springframework.core.annotation.Order;
import org.springframework.stereotype.Component;
import org.springframework.web.filter.OncePerRequestFilter;

import java.io.*;
import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.TimeUnit;

/** Jackson이 요청 본문을 읽기 전에 전송 경로, 인증 헤더, 본문의 실제 바이트 수를 확인한다. */
@Component
@Order(Ordered.HIGHEST_PRECEDENCE + 1)
public class RequestBoundaryFilter extends OncePerRequestFilter {
    static final int MAX_BODY = 128 * 1024;
    private static final Set<String> PUBLIC = Set.of("/auth/login", "/auth/activate",
            "/auth/password-reset/complete", "/auth/password-reset/requests");
    private static final long WINDOW = TimeUnit.MINUTES.toNanos(1);
    private record Bucket(long start, int count) {}
    private final Map<String, Bucket> attempts = new HashMap<>();

    private synchronized boolean admit(String peer) {
        long now = System.nanoTime();
        Bucket slot = attempts.get(peer);
        if (slot == null || now - slot.start >= WINDOW) {
            if (attempts.size() >= 4096) {
                attempts.values().removeIf(b -> now - b.start >= WINDOW);
                if (attempts.size() >= 4096 && slot == null) return false;
            }
            attempts.put(peer, new Bucket(now, 1));
            return true;
        }
        if (slot.count >= 60) return false;
        attempts.put(peer, new Bucket(slot.start, slot.count + 1));
        return true;
    }

    private static boolean local(String address) {
        try { return address != null && InetAddress.ofLiteral(address).isLoopbackAddress(); }
        catch (IllegalArgumentException e) { return false; }
    }

    @Override
    protected void doFilterInternal(HttpServletRequest req, HttpServletResponse res, FilterChain chain)
            throws IOException, ServletException {
        if (!req.isSecure() && !(local(req.getRemoteAddr()) && local(req.getLocalAddr()))) {
            reject(res, 403, "HTTPS_REQUIRED");
            return;
        }
        if (!Set.of("POST", "PUT", "PATCH").contains(req.getMethod())) {
            chain.doFilter(req, res);
            return;
        }
        String path = req.getRequestURI().substring(req.getContextPath().length());
        boolean publicRequest = PUBLIC.contains(path) && "POST".equals(req.getMethod());
        if (publicRequest && !admit(req.getRemoteAddr() + "|" + path)) {
            res.setHeader("Retry-After", "60");
            reject(res, 429, "RESOURCE_EXHAUSTED");
            return;
        }
        if (!publicRequest) {
            var headers = req.getHeaders("Authorization");
            String bearer = headers.hasMoreElements() ? headers.nextElement() : "";
            if (!bearer.startsWith("Bearer ") || bearer.length() <= 7 || headers.hasMoreElements()) {
                res.setHeader("WWW-Authenticate", "Bearer");
                reject(res, 401, "AUTHENTICATION_REQUIRED");
                return;
            }
        }
        int limit = "/academic/batches/preview".equals(path) ? 512 * 1024 : MAX_BODY;
        if (req.getContentLengthLong() > limit) {
            reject(res, 413, "REQUEST_TOO_LARGE");
            return;
        }
        byte[] bytes = req.getInputStream().readNBytes(limit + 1);
        if (bytes.length > limit) { reject(res, 413, "REQUEST_TOO_LARGE"); return; }
        chain.doFilter(new HttpServletRequestWrapper(req) {
            private final ByteArrayInputStream input = new ByteArrayInputStream(bytes);
            @Override public ServletInputStream getInputStream() {
                return new ServletInputStream() {
                    @Override public int read() { return input.read(); }
                    @Override public int read(byte[] b, int off, int len) { return input.read(b, off, len); }
                    @Override public boolean isFinished() { return input.available() == 0; }
                    @Override public boolean isReady() { return true; }
                    @Override public void setReadListener(ReadListener listener) { throw new UnsupportedOperationException(); }
                };
            }
            @Override public BufferedReader getReader() {
                return new BufferedReader(new InputStreamReader(getInputStream(), StandardCharsets.UTF_8));
            }
        }, res);
    }

    private static void reject(HttpServletResponse response, int status, String code) throws IOException {
        response.setStatus(status);
        response.setContentType("application/json");
        response.setHeader("Cache-Control", "no-store");
        String id = RequestIdFilter.currentId();
        response.getWriter().write("{\"code\":\"" + code + "\",\"requestId\":"
                + (id == null ? "null" : "\"" + id + "\"") + "}");
    }
}
