package com.mirukusora26.sbe.apidocs;

import com.fasterxml.jackson.annotation.JsonInclude;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.ops.v1.OperationsGrpc;
import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import io.swagger.v3.oas.annotations.Hidden;
import jakarta.servlet.ServletException;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;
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
import tools.jackson.databind.JsonNode;

import static org.springframework.http.HttpMethod.GET;

/** 로그인 화면을 제공하고 문서마다 코어의 운영 조회 권한을 다시 확인한다. */
@Hidden
@RestController
public class AdminApiDocsController {
    private static final String HOME = "/admin/api-docs";
    private static final String CATALOG = HOME + "/catalog";
    private static final String DOCUMENT = CATALOG + "/{code}";
    private static final String CORE = "sbe";
    private static final String CORE_OPENAPI = "/v3/api-docs";
    private static final String PAGE_CSP = "default-src 'none'; script-src 'self'; style-src 'self'; "
            + "style-src-attr 'unsafe-inline'; connect-src 'self'; img-src data:; "
            + "base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

    private final GatewayRpc gateway;
    private final OperationsGrpc.OperationsBlockingStub ops;
    private final ApiDocsSources sources;

    AdminApiDocsController(ManagedChannel channel, GatewayRpc gateway, ApiDocsSources sources) {
        this.gateway = gateway;
        this.ops = OperationsGrpc.newBlockingStub(channel);
        this.sources = sources;
    }

    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[] {
                paths.matcher(GET, HOME), paths.matcher(GET, HOME + "/"),
                paths.matcher(GET, HOME + "/catalog.css"), paths.matcher(GET, HOME + "/catalog.js"),
                paths.matcher(GET, CATALOG), paths.matcher(GET, DOCUMENT)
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

    /** 코어의 기존 Springdoc 명세를 같은 서블릿 컨텍스트에서 제공한다. */
    @GetMapping(CATALOG + "/" + CORE)
    void coreDocument(HttpServletRequest request, HttpServletResponse response)
            throws ServletException, IOException {
        requireOperator(request);
        response.setHeader(HttpHeaders.CACHE_CONTROL, CacheControl.noStore().getHeaderValue());
        request.getRequestDispatcher(CORE_OPENAPI).forward(request, response);
    }

    @GetMapping(DOCUMENT)
    ResponseEntity<JsonNode> document(@PathVariable String code, HttpServletRequest request) {
        requireOperator(request);
        return ResponseEntity.ok().cacheControl(CacheControl.noStore())
                .contentType(MediaType.APPLICATION_JSON).body(sources.read(code));
    }

    private void requireOperator(HttpServletRequest request) {
        var authorization = request.getHeaders(HttpHeaders.AUTHORIZATION);
        if (!authorization.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        String bearer = authorization.nextElement();
        if (authorization.hasMoreElements()) throw Status.UNAUTHENTICATED.asRuntimeException();
        // CoreReadiness는 Rust에서 활성 사용자 세션과 core.ops.read 권한을 검사한다.
        gateway.forSession(ops, bearer).coreReadiness(Empty.getDefaultInstance());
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
