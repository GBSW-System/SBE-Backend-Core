package com.mirukusora26.sbe.apidocs;

import jakarta.servlet.FilterChain;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;
import java.util.Set;
import java.util.regex.Pattern;
import org.springframework.http.HttpHeaders;
import org.springframework.web.filter.OncePerRequestFilter;

import com.mirukusora26.sbe.apidocs.ApiDocsLanConfiguration.LanSettings;

/** 문서 전용 수신 포트에서 로그인과 문서 읽기에 필요한 요청만 허용한다. */
final class ApiDocsLanFilter extends OncePerRequestFilter {
    private static final String HOME = "/admin/api-docs";
    private static final Set<String> GET_PATHS = Set.of(
            HOME, HOME + "/", HOME + "/catalog", HOME + "/catalog.css", HOME + "/catalog.js",
            "/swagger-ui/swagger-ui-bundle.js", "/swagger-ui/swagger-ui.css");
    private static final Set<String> POST_PATHS = Set.of("/auth/login", "/auth/logout");
    private static final Pattern SERVICE_DOCUMENT = Pattern.compile(
            HOME + "/catalog/[a-z][a-z0-9_-]{0,63}(?:/status|/revisions(?:/[1-9][0-9]{0,18})?)?");

    private final LanSettings settings;

    ApiDocsLanFilter(LanSettings settings) {
        this.settings = settings;
    }

    @Override
    protected boolean shouldNotFilter(HttpServletRequest request) {
        return !settings.enabled() || request.getLocalPort() != settings.port();
    }

    @Override
    protected void doFilterInternal(HttpServletRequest request, HttpServletResponse response, FilterChain chain)
            throws ServletException, IOException {
        String path = request.getRequestURI().substring(request.getContextPath().length());
        if (request.isSecure() && LanSettings.privateIpv4(request.getRemoteAddr()) != null
                && allowed(request.getMethod(), path)) {
            chain.doFilter(request, response);
            return;
        }
        response.setHeader(HttpHeaders.CACHE_CONTROL, "no-store");
        response.setStatus(HttpServletResponse.SC_NOT_FOUND);
    }

    private static boolean allowed(String method, String path) {
        return switch (method) {
            case "GET" -> GET_PATHS.contains(path) || SERVICE_DOCUMENT.matcher(path).matches();
            case "POST" -> POST_PATHS.contains(path);
            default -> false;
        };
    }
}
