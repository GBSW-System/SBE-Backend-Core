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
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CompletionException;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ConcurrentMap;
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
import tools.jackson.databind.ObjectReader;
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
    private final List<String> codes;
    private final ObjectReader documentReader;
    private final HttpClient http;
    private final Semaphore requests = new Semaphore(8);
    private final ConcurrentMap<String, CompletableFuture<byte[]>> downloads = new ConcurrentHashMap<>();

    ApiDocsSources(Environment environment, JsonMapper json) {
        this.documentReader = json.reader().with(DeserializationFeature.FAIL_ON_TRAILING_TOKENS,
                DeserializationFeature.FAIL_ON_READING_DUP_TREE_KEY);
        this.sources = configuredSources(Binder.get(environment)
                .bind("sbe.api-docs.sources", Bindable.mapOf(String.class, SourceSettings.class))
                .orElseGet(Map::of));
        this.codes = sources.keySet().stream().sorted().toList();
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
        return codes;
    }

    byte[] read(String code) {
        HttpRequest request = sources.get(code);
        if (request == null) throw new Failure(Reason.NOT_FOUND);
        var started = new CompletableFuture<byte[]>();
        var downloading = downloads.putIfAbsent(code, started);
        if (downloading == null) {
            startDownload(code, request, started);
            downloading = started;
        }
        try {
            return downloading.get();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new Failure(Reason.UNAVAILABLE);
        } catch (ExecutionException e) {
            if (e.getCause() instanceof Failure failure) throw new Failure(failure.reason);
            throw new Failure(Reason.UNAVAILABLE);
        }
    }

    /** 같은 출처를 동시에 확인하는 요청은 진행 중인 다운로드만 공유한다. */
    private void startDownload(String code, HttpRequest request, CompletableFuture<byte[]> result) {
        if (!requests.tryAcquire()) {
            downloads.remove(code, result);
            result.completeExceptionally(new Failure(Reason.BUSY));
            return;
        }
        CompletableFuture<HttpResponse<byte[]>> transport;
        try {
            transport = http.sendAsync(request, HttpResponse.BodyHandlers.limiting(
                    HttpResponse.BodyHandlers.ofByteArray(), MAX_DOCUMENT_BYTES));
        } catch (RuntimeException e) {
            downloads.remove(code, result);
            requests.release();
            result.completeExceptionally(e);
            return;
        }
        // 전송 Future와 제한 시간 Future를 분리해야 본문 대기 시간 초과 시 전송을 취소할 수 있다.
        transport.copy().orTimeout(TIMEOUT.toMillis(), TimeUnit.MILLISECONDS).thenApply(this::validate)
                .whenComplete((body, error) -> {
                    Throwable cause = error instanceof CompletionException ? error.getCause() : error;
                    if (cause instanceof TimeoutException) transport.cancel(true);
                    downloads.remove(code, result);
                    requests.release();
                    if (error == null) result.complete(body);
                    else if (cause instanceof Failure failure) result.completeExceptionally(failure);
                    else result.completeExceptionally(new Failure(
                            cause instanceof TimeoutException || cause instanceof java.net.http.HttpTimeoutException
                                    ? Reason.TIMEOUT : Reason.UNAVAILABLE));
                });
    }

    private byte[] validate(HttpResponse<byte[]> response) {
        if (response.statusCode() == 401 || response.statusCode() == 403) {
            throw new Failure(Reason.AUTH_FAILED);
        }
        if (response.statusCode() != 200) throw new Failure(Reason.UNAVAILABLE);
        try {
            var doc = documentReader.readTree(response.body());
            var version = doc.path("openapi").stringValue("");
            if (!doc.isObject() || !version.startsWith("3.") || !doc.path("paths").isObject()) {
                throw new Failure(Reason.INVALID_DOCUMENT);
            }
            return response.body();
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
