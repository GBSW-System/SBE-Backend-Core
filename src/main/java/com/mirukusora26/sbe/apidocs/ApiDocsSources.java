package com.mirukusora26.sbe.apidocs;

import com.mirukusora26.sbe.web.RequestBoundaryFilter;
import jakarta.annotation.PreDestroy;
import java.net.ProxySelector;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Semaphore;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.regex.Pattern;
import org.springframework.boot.context.properties.bind.Bindable;
import org.springframework.boot.context.properties.bind.Binder;
import org.springframework.core.env.Environment;
import org.springframework.stereotype.Component;
import tools.jackson.core.JacksonException;
import tools.jackson.databind.DeserializationFeature;
import tools.jackson.databind.json.JsonMapper;

/** 운영 설정에 등록한 서브 백엔드에서 OpenAPI 명세를 읽는다. */
@Component
class ApiDocsSources {
    private static final Pattern SERVICE_CODE = Pattern.compile("[a-z][a-z0-9_-]{0,63}");
    private static final Pattern SOURCE_TOKEN = Pattern.compile("[A-Za-z0-9_-]{32,128}");
    private static final Duration TIMEOUT = Duration.ofSeconds(5);
    static final long MAX_DOCUMENT_BYTES = 2L * 1024 * 1024;

    record SourceSettings(String origin, String token) {
        @Override public String toString() { return "SourceSettings[redacted]"; }
    }

    private final Map<String, HttpRequest> sources;
    private final JsonMapper json;
    private final HttpClient http;
    private final Semaphore requests = new Semaphore(8);

    ApiDocsSources(Environment environment, JsonMapper json) {
        this.json = json;
        this.sources = configuredSources(Binder.get(environment)
                .bind("sbe.api-docs.sources", Bindable.mapOf(String.class, SourceSettings.class))
                .orElseGet(Map::of));
        this.http = HttpClient.newBuilder()
                .connectTimeout(Duration.ofSeconds(2))
                .proxy(ProxySelector.of(null))
                .followRedirects(HttpClient.Redirect.NEVER)
                .build();
    }

    private static Map<String, HttpRequest> configuredSources(Map<String, SourceSettings> settings) {
        var result = new LinkedHashMap<String, HttpRequest>();
        settings.forEach((code, source) -> {
            if (source.token() == null || source.token().isBlank()) return;
            if (!SERVICE_CODE.matcher(code).matches() || !SOURCE_TOKEN.matcher(source.token()).matches()) {
                throw new IllegalStateException("API 문서 출처 코드나 토큰 형식이 올바르지 않습니다.");
            }
            result.put(code, HttpRequest.newBuilder(documentUri(code, source.origin()))
                    .timeout(TIMEOUT)
                    .header("X-SBE-Docs-Token", source.token())
                    .header("Accept", "application/json")
                    .GET()
                    .build());
        });
        return Map.copyOf(result);
    }

    /** 요청에는 서비스 코드만 받는다. 호스트와 포트는 코어 운영 설정에서만 읽는다. */
    private static URI documentUri(String code, String origin) {
        URI base;
        try {
            base = URI.create(origin == null ? "" : origin);
        } catch (IllegalArgumentException ignored) {
            throw new IllegalStateException("API 문서 출처에는 올바른 서비스 주소가 필요합니다.");
        }
        String scheme = base.getScheme();
        boolean https = "https".equalsIgnoreCase(scheme);
        boolean localHttp = "http".equalsIgnoreCase(scheme)
                && RequestBoundaryFilter.isLoopback(base.getHost());
        if ((!https && !localHttp) || base.getHost() == null
                || base.getRawUserInfo() != null || base.getRawQuery() != null || base.getRawFragment() != null
                || base.getPort() == 0 || base.getPort() > 65535
                || !(base.getRawPath().isEmpty() || "/".equals(base.getRawPath()))) {
            throw new IllegalStateException("API 문서 출처는 경로가 없는 HTTPS 주소 또는 로컬 HTTP 주소여야 합니다.");
        }
        return base.resolve("/api/" + code + "/v3/api-docs");
    }

    List<String> codes() {
        return sources.keySet().stream().sorted().toList();
    }

    byte[] read(String code) {
        HttpRequest request = sources.get(code);
        if (request == null) throw new Failure(Reason.NOT_FOUND);
        if (!requests.tryAcquire()) throw new Failure(Reason.BUSY);
        try {
            return download(request);
        } finally {
            requests.release();
        }
    }

    private byte[] download(HttpRequest request) {
        var future = http.sendAsync(request, HttpResponse.BodyHandlers.limiting(
                HttpResponse.BodyHandlers.ofByteArray(), MAX_DOCUMENT_BYTES));
        try {
            var response = future.get(TIMEOUT.toMillis(), TimeUnit.MILLISECONDS);
            if (response.statusCode() == 401 || response.statusCode() == 403) {
                throw new Failure(Reason.AUTH_FAILED);
            }
            if (response.statusCode() != 200) throw new Failure(Reason.UNAVAILABLE);
            var doc = json.reader().with(DeserializationFeature.FAIL_ON_TRAILING_TOKENS)
                    .with(DeserializationFeature.FAIL_ON_READING_DUP_TREE_KEY).readTree(response.body());
            var version = doc.path("openapi").stringValue("");
            if (!doc.isObject() || !version.startsWith("3.") || !doc.path("paths").isObject()) {
                throw new Failure(Reason.INVALID_DOCUMENT);
            }
            return response.body();
        } catch (TimeoutException e) {
            future.cancel(true);
            throw new Failure(Reason.TIMEOUT);
        } catch (InterruptedException e) {
            future.cancel(true);
            Thread.currentThread().interrupt();
            throw new Failure(Reason.UNAVAILABLE);
        } catch (ExecutionException e) {
            throw new Failure(e.getCause() instanceof java.net.http.HttpTimeoutException
                    ? Reason.TIMEOUT : Reason.UNAVAILABLE);
        } catch (JacksonException e) {
            throw new Failure(Reason.INVALID_DOCUMENT);
        }
    }

    @PreDestroy
    void close() { http.shutdownNow(); }

    enum Reason { NOT_FOUND, BUSY, TIMEOUT, AUTH_FAILED, INVALID_DOCUMENT, UNAVAILABLE }

    static final class Failure extends RuntimeException {
        final Reason reason;
        Failure(Reason reason) { super(reason.name()); this.reason = reason; }
    }
}
