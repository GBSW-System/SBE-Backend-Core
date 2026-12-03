package com.mirukusora26.sbe.apidocs;

import com.fasterxml.jackson.annotation.JsonInclude;
import com.google.protobuf.ByteString;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.apidoc.v1.ApiDocHistoryGrpc;
import com.mirukusora26.sbe.grpc.apidoc.v1.FetchResult;
import com.mirukusora26.sbe.grpc.apidoc.v1.ObserveRequest;
import com.mirukusora26.sbe.grpc.apidoc.v1.RevisionRequest;
import com.mirukusora26.sbe.grpc.apidoc.v1.SourceRequest;
import com.mirukusora26.sbe.grpc.ops.v1.OperationsGrpc;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import io.swagger.v3.oas.annotations.Hidden;
import jakarta.servlet.http.HttpServletRequest;
import java.net.URI;
import java.util.List;
import java.util.stream.Stream;
import org.springframework.core.io.ClassPathResource;
import org.springframework.core.io.Resource;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.RestController;

import static org.springframework.http.HttpMethod.GET;

/** 로그인 화면을 제공하고 문서마다 코어의 운영 조회 권한을 다시 확인한다. */
@Hidden
@RestController
public class AdminApiDocsController {
    private static final String HOME = "/admin/api-docs";
    private static final String CATALOG = HOME + "/catalog";
    private static final String DOCUMENT = CATALOG + "/{code}";
    private static final String CORE = "sbe";
    private static final String STATUS = DOCUMENT + "/status";
    private static final String REVISIONS = DOCUMENT + "/revisions";
    private static final String REVISION = REVISIONS + "/{revision}";
    private static final String PAGE_CSP = "default-src 'none'; script-src 'self'; style-src 'self'; "
            + "style-src-attr 'unsafe-inline'; connect-src 'self'; img-src data:; "
            + "base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

    private final GatewayRpc gateway;
    private final OperationsGrpc.OperationsBlockingStub ops;
    private final ApiDocHistoryGrpc.ApiDocHistoryBlockingStub history;
    private final ApiDocsSources sources;
    private final CoreApiDocSpec coreSpec;

    AdminApiDocsController(ManagedChannel channel, GatewayRpc gateway, ApiDocsSources sources, CoreApiDocSpec coreSpec) {
        this.gateway = gateway;
        this.ops = OperationsGrpc.newBlockingStub(channel);
        this.history = ApiDocHistoryGrpc.newBlockingStub(channel);
        this.sources = sources;
        this.coreSpec = coreSpec;
    }

    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
                paths.matcher(GET, HOME), paths.matcher(GET, HOME + "/"),
                paths.matcher(GET, HOME + "/catalog.css"), paths.matcher(GET, HOME + "/catalog.js"),
                paths.matcher(GET, CATALOG), paths.matcher(GET, DOCUMENT), paths.matcher(GET, STATUS),
                paths.matcher(GET, REVISIONS), paths.matcher(GET, REVISION)
        };
    }

    @GetMapping(value = HOME, produces = MediaType.TEXT_HTML_VALUE)
    ResponseEntity<Resource> home() {
        return ResponseEntity.ok().cacheControl(CacheControl.noStore())
                .header("Content-Security-Policy", PAGE_CSP).header("Referrer-Policy", "no-referrer")
                .contentType(MediaType.TEXT_HTML)
                .body(new ClassPathResource("static/admin/api-docs/index.html"));
    }

    @GetMapping(HOME + "/")
    ResponseEntity<Void> canonicalHome(HttpServletRequest request) {
        return ResponseEntity.status(HttpStatus.PERMANENT_REDIRECT).cacheControl(CacheControl.noStore())
                .location(URI.create(request.getContextPath() + HOME)).build();
    }

    @JsonInclude(JsonInclude.Include.NON_NULL)
    record Source(String code, String name) {}
    record Catalog(List<Source> sources) {}

    @GetMapping(CATALOG)
    ResponseEntity<Catalog> list(HttpServletRequest request) {
        requireOperator(request);
        var registered = sources.codes().stream()
                .filter(code -> !CORE.equals(code))
                .map(code -> new Source(code, null));
        var all = Stream.concat(Stream.of(new Source(CORE, "SBE Core")), registered).toList();
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(new Catalog(all));
    }

    @JsonInclude(JsonInclude.Include.NON_NULL)
    record StatusView(String registryStatus, List<Integer> activePorts, Long lastPortReportAt, Long lastFetchAt,
                      String lastFetchResult, Long latestRevision) {}
    record RevisionItem(long revision, long recordedAt, String sha256) {}
    record RevisionPage(List<RevisionItem> items) {}

    @GetMapping(DOCUMENT)
    ResponseEntity<byte[]> document(@PathVariable String code, HttpServletRequest request) {
        String bearer = requireOperator(request);
        requireConfigured(code);
        byte[] document;
        try {
            document = CORE.equals(code) ? coreSpec.read(request) : sources.read(code);
        } catch (ApiDocsSources.Failure failure) {
            var fetchState = switch (failure.reason) {
                case AUTH_FAILED -> FetchResult.FETCH_RESULT_AUTH_FAILED;
                case TIMEOUT -> FetchResult.FETCH_RESULT_TIMEOUT;
                case INVALID_DOCUMENT -> FetchResult.FETCH_RESULT_INVALID_DOCUMENT;
                case BUSY -> FetchResult.FETCH_RESULT_BUSY;
                case NOT_FOUND, UNAVAILABLE -> FetchResult.FETCH_RESULT_UNREACHABLE;
            };
            observe(bearer, code, fetchState, ByteString.EMPTY);
            throw failure;
        }
        observe(bearer, code, FetchResult.FETCH_RESULT_OK, ByteString.copyFrom(document));
        return jsonDocument(document);
    }

    @GetMapping(STATUS)
    ResponseEntity<StatusView> status(@PathVariable String code, HttpServletRequest request) {
        String bearer = requireOperator(request);
        requireConfigured(code);
        var value = gateway.forSession(history, bearer).getStatus(source(code));
        return ResponseEntity.ok().cacheControl(CacheControl.noStore())
                .body(new StatusView(value.getRegistryStatus(), value.getActivePortsList(),
                        value.hasLastPortReportAt() ? value.getLastPortReportAt() : null,
                        value.hasLastFetchAt() ? value.getLastFetchAt() : null,
                        value.getLastFetchResult().name().replace("FETCH_RESULT_", ""),
                        value.hasLatestRevision() ? value.getLatestRevision() : null));
    }

    @GetMapping(REVISIONS)
    ResponseEntity<RevisionPage> revisions(@PathVariable String code, HttpServletRequest request) {
        String bearer = requireOperator(request);
        requireConfigured(code);
        var entries = gateway.forSession(history, bearer).listRevisions(source(code)).getItemsList().stream()
                .map(entry -> new RevisionItem(entry.getRevision(), entry.getRecordedAt(), entry.getSha256()))
                .toList();
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(new RevisionPage(entries));
    }

    @GetMapping(REVISION)
    ResponseEntity<byte[]> revision(@PathVariable String code, @PathVariable long revision,
                                    HttpServletRequest request) {
        String bearer = requireOperator(request);
        requireConfigured(code);
        if (revision <= 0) throw Status.INVALID_ARGUMENT.asRuntimeException();
        var entry = gateway.forSession(history, bearer).getRevision(RevisionRequest.newBuilder()
                .setSourceCode(code).setRevision(revision).build());
        return jsonDocument(entry.getDocumentJson().toByteArray());
    }

    private static SourceRequest source(String code) {
        return SourceRequest.newBuilder().setSourceCode(code).build();
    }

    private void requireConfigured(String code) {
        if (!CORE.equals(code) && !sources.codes().contains(code)) {
            throw new ApiDocsSources.Failure(ApiDocsSources.Reason.NOT_FOUND);
        }
    }

    private void observe(String bearer, String code, FetchResult fetchState, ByteString document) {
        gateway.forSession(history, bearer).observe(ObserveRequest.newBuilder()
                .setSourceCode(code).setResult(fetchState).setDocumentJson(document).build());
    }

    private static ResponseEntity<byte[]> jsonDocument(byte[] document) {
        return ResponseEntity.ok().cacheControl(CacheControl.noStore())
                .contentType(MediaType.APPLICATION_JSON).body(document);
    }

    private String requireOperator(HttpServletRequest request) {
        var authorization = request.getHeaders(HttpHeaders.AUTHORIZATION);
        if (!authorization.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        String bearer = authorization.nextElement();
        if (authorization.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        // CoreReadiness는 Rust에서 활성 사용자 세션과 core.ops.read 권한을 검사한다.
        gateway.forSession(ops, bearer).coreReadiness(Empty.getDefaultInstance());
        return bearer;
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> authError(StatusRuntimeException error) {
        return noStore(ApiError.fromGrpc(error, "API_DOCS_SOURCE_NOT_FOUND", "API_DOCS_CONFLICT"));
    }

    @ExceptionHandler(ApiDocsSources.Failure.class)
    ResponseEntity<ApiError> sourceError(ApiDocsSources.Failure error) {
        var result = switch (error.reason) {
            case NOT_FOUND -> ApiError.response(HttpStatus.NOT_FOUND, "API_DOCS_SOURCE_NOT_FOUND");
            case BUSY -> ApiError.response(HttpStatus.TOO_MANY_REQUESTS, "API_DOCS_BUSY");
            case TIMEOUT -> ApiError.response(HttpStatus.GATEWAY_TIMEOUT, "API_DOCS_SOURCE_TIMEOUT");
            case AUTH_FAILED -> ApiError.response(HttpStatus.BAD_GATEWAY, "API_DOCS_SOURCE_AUTH_FAILED");
            case INVALID_DOCUMENT -> ApiError.response(HttpStatus.BAD_GATEWAY, "API_DOCS_SOURCE_INVALID_DOCUMENT");
            case UNAVAILABLE -> ApiError.response(HttpStatus.BAD_GATEWAY, "API_DOCS_SOURCE_UNAVAILABLE");
        };
        return noStore(result);
    }

    private static ResponseEntity<ApiError> noStore(ResponseEntity<ApiError> result) {
        var headers = HttpHeaders.copyOf(result.getHeaders());
        headers.setCacheControl(CacheControl.noStore());
        return new ResponseEntity<>(result.getBody(), headers, result.getStatusCode());
    }
}
