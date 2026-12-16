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
import java.util.regex.Pattern;

/** Jackson이 요청 본문을 읽기 전에 전송 경로, 인증 헤더, 본문의 실제 바이트 수를 확인한다. */
@Component
@Order(Ordered.HIGHEST_PRECEDENCE + 1)
public class RequestBoundaryFilter extends OncePerRequestFilter {
    static final int MAX_BODY = 128 * 1024;
    // Allow for JSON escapes in the larger inputs accepted by the delegated AI API.
    private static final int MAX_SERVICE_TURN_BODY = 640 * 1024;
    private static final Pattern SERVICE_TURN = Pattern.compile("/service-account/ai/sessions/[1-9][0-9]{0,18}/ai-turns");
    private static final int MAX_COMPLETION_BODY = 2560 * 1024;
    private static final String COMPLETION = "/service-account/ai/completions";
    private static final Set<String> PUBLIC = Set.of("/auth/login", "/auth/activate",
            "/auth/password-reset/complete", "/auth/password-reset/requests",
            "/admin/create");
    private static final Set<String> BODY_METHODS = Set.of("POST", "PUT", "PATCH");
    /** 연결의 양끝이 루프백일 때만 받는 경로. Bearer 토큰 대신 이 조건이 접근을 제한한다. */
    private static final String LOCAL_ONLY = "/admin/create";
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

    /**
     * 문자열 IP 주소가 루프백(127.0.0.0/8 또는 ::1)인지 확인한다. 호스트 이름은 해석하지 않는다.
     *
     * @param address 검사할 IP 리터럴. null이나 형식 오류는 false
     * @return 루프백 주소이면 true
     */
    public static boolean isLoopback(String address) {
        return local(address);
    }

    /**
     * 요청의 Host 헤더가 루프백 이름인지 확인한다. 공격자 도메인이 127.0.0.1로 해석되는 DNS 리바인딩을 막는다.
     *
     * @param serverName 컨테이너가 Host 헤더에서 읽은 호스트 이름(포트 제외)
     * @return localhost, 127.0.0.1 또는 ::1이면 true
     */
    public static boolean isLocalHostName(String serverName) {
        return serverName != null
                && Set.of("localhost", "127.0.0.1", "[::1]", "::1").contains(serverName.toLowerCase(java.util.Locale.ROOT));
    }

    private static boolean local(String address) {
        try { return address != null && InetAddress.ofLiteral(address).isLoopbackAddress(); }
        catch (IllegalArgumentException e) { return false; }
    }

    /** 단일 Bearer 토큰의 형식을 검사한다. 쉼표는 여러 헤더가 합쳐진 값일 수 있다. */
    public static boolean isBearer(String value) {
        final String prefix = "Bearer ";
        if (value == null || value.length() <= prefix.length() || !value.startsWith(prefix)) return false;
        for (int i = prefix.length(); i < value.length(); i++) {
            char c = value.charAt(i);
            if (c < '!' || c > '~' || c == ',') return false;
        }
        return true;
    }

    @Override
    protected void doFilterInternal(HttpServletRequest req, HttpServletResponse res, FilterChain chain)
            throws IOException, ServletException {
        if (!req.isSecure() && !(local(req.getRemoteAddr()) && local(req.getLocalAddr()))) {
            reject(res, 403, "HTTPS_REQUIRED");
            return;
        }
        String method = req.getMethod();
        boolean hasBody = BODY_METHODS.contains(method);
        String path = req.getRequestURI().substring(req.getContextPath().length());
        boolean publicRequest = "POST".equals(method) && PUBLIC.contains(path);

        var authorization = req.getHeaders("Authorization");
        String bearer = authorization.hasMoreElements() ? authorization.nextElement() : null;
        boolean protectedMutation = (hasBody || "DELETE".equals(method)) && !publicRequest;
        if (authorization.hasMoreElements() || (bearer != null && !isBearer(bearer))
                || (protectedMutation && bearer == null)) {
            res.setHeader("WWW-Authenticate", "Bearer");
            reject(res, 401, "AUTHENTICATION_REQUIRED");
            return;
        }
        if (!hasBody) {
            chain.doFilter(req, res);
            return;
        }
        if (LOCAL_ONLY.equals(path) && !(local(req.getRemoteAddr()) && local(req.getLocalAddr())
                && isLocalHostName(req.getServerName()))) {
            reject(res, 403, "LOCAL_ONLY");
            return;
        }
        if (publicRequest && !admit(req.getRemoteAddr() + "|" + path)) {
            res.setHeader("Retry-After", "60");
            reject(res, 429, "RESOURCE_EXHAUSTED");
            return;
        }
        int limit = bodyLimit(method, path);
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

    private static int bodyLimit(String method, String path) {
        if ("POST".equals(method)) {
            if (SERVICE_TURN.matcher(path).matches()) return MAX_SERVICE_TURN_BODY;
            if (COMPLETION.equals(path)) return MAX_COMPLETION_BODY;
        }
        return "/academic/batches/preview".equals(path) ? 512 * 1024 : MAX_BODY;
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
