package com.mirukusora26.sbe.registry;

import com.mirukusora26.sbe.web.ApiError;
import com.mirukusora26.sbe.grpc.services.v1.*;
import io.grpc.StatusRuntimeException;
import org.springframework.http.*;
import org.springframework.http.converter.HttpMessageNotReadableException;
import org.springframework.security.web.servlet.util.matcher.PathPatternRequestMatcher;
import org.springframework.security.web.util.matcher.RequestMatcher;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.annotation.MethodArgumentTypeMismatchException;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import java.util.List;

@RestController
public class SchoolServiceController {
    private static final String REGISTRY = "/admin/services";
    private static final String STATUS = REGISTRY + "/{id}/status";
    private static final String ACCOUNTS = REGISTRY + "/{id}/accounts";
    private static final String OWN_CONFIGURATION = "/service-account/configuration";
    private final SchoolServiceClient client;
    private final JsonMapper json;

    SchoolServiceController(SchoolServiceClient client, JsonMapper json) {
        this.client = client;
        this.json = json;
    }

    public static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                paths.matcher(HttpMethod.POST, REGISTRY), paths.matcher(HttpMethod.PUT, STATUS),
                paths.matcher(HttpMethod.POST, ACCOUNTS), paths.matcher(HttpMethod.DELETE, ACCOUNTS + "/{accountId}")
        };
    }

    public static RequestMatcher[] readMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{paths.matcher(HttpMethod.GET, REGISTRY + "/{id}"),
                paths.matcher(HttpMethod.GET, OWN_CONFIGURATION)};
    }

    record Summary(long id, String code, String name, String status, long revision, List<Long> requiredServiceIds) {
        static Summary from(ServiceInfo result) {
            return new Summary(result.getId(), result.getCode(), result.getName(), result.getStatus(),
                    result.getRevision(), result.getRequiredServiceIdsList());
        }
    }

    record Credential(long accountId, String accessToken) {
        // 응답 로깅에 평문 자격 증명이 남지 않게 한다.
        @Override public String toString() { return "Credential[redacted]"; }
    }

    @PostMapping(value = REGISTRY, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<?> register(@RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var code = body.get("code");
        var name = body.get("name");
        if (code == null || !code.isString() || name == null || !name.isString()) return invalid();
        var request = RegisterServiceRequest.newBuilder().setCode(code.stringValue()).setName(name.stringValue());
        var required = body.get("requiredServiceIds");
        if (required != null) {
            if (!required.isArray() || required.size() > 64) return invalid();
            for (var id : required) {
                if (!isLong(id) || id.longValue() <= 0) return invalid();
                request.addRequiredServiceIds(id.longValue());
            }
        }
        return ResponseEntity.status(HttpStatus.CREATED).body(Summary.from(client.register(request.build(), bearer)));
    }

    @GetMapping(REGISTRY + "/{id}")
    Summary get(@PathVariable long id,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return Summary.from(client.get(id, bearer));
    }

    @PutMapping(value = STATUS, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<?> status(@PathVariable long id, @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var expected = body.get("expectedRevision");
        var active = body.get("active");
        if (!isLong(expected) || expected.longValue() < 0 || active == null || !active.isBoolean()) return invalid();
        var request = SetServiceStatusRequest.newBuilder().setId(id).setActive(active.booleanValue())
                .setExpectedRevision(expected.longValue()).build();
        return ResponseEntity.ok(Summary.from(client.status(request, bearer)));
    }

    @PostMapping(value = ACCOUNTS, consumes = MediaType.APPLICATION_JSON_VALUE)
    ResponseEntity<?> issue(@PathVariable long id, @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var name = body.get("name");
        var scopes = body.get("scopes");
        if (name == null || !name.isString() || scopes == null || !scopes.isArray()
                || scopes.isEmpty() || scopes.size() > 64) return invalid();
        var request = IssueServiceAccountRequest.newBuilder().setServiceId(id).setName(name.stringValue());
        for (var scope : scopes) {
            if (!scope.isString()) return invalid();
            request.addScopes(scope.stringValue());
        }
        var result = client.issue(request.build(), bearer);
        return ResponseEntity.status(HttpStatus.CREATED).cacheControl(CacheControl.noStore())
                .body(new Credential(result.getAccountId(), result.getAccessToken()));
    }

    @DeleteMapping(ACCOUNTS + "/{accountId}")
    ResponseEntity<Void> revoke(@PathVariable long id, @PathVariable long accountId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        client.revoke(id, accountId, bearer);
        return ResponseEntity.noContent().build();
    }

    @GetMapping(OWN_CONFIGURATION)
    ResponseEntity<ObjectNode> own(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var value = client.ownConfiguration(bearer);
        var body = json.createObjectNode().put("serviceId", value.getServiceId())
                .put("configurationRevision", value.getConfigurationRevision());
        if (value.hasConfigurationJson()) body.set("configuration", json.readTree(value.getConfigurationJson()));
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    private static boolean isLong(JsonNode node) {
        return node != null && node.isIntegralNumber() && node.canConvertToLong();
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalid() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> grpcError(StatusRuntimeException e) {
        return switch (e.getStatus().getCode()) {
            case ALREADY_EXISTS -> ApiError.response(HttpStatus.CONFLICT, "SERVICE_ALREADY_EXISTS");
            case FAILED_PRECONDITION -> ApiError.response(HttpStatus.CONFLICT, "SERVICE_STATE_CONFLICT");
            default -> ApiError.fromGrpc(e, "SERVICE_RESOURCE_NOT_FOUND", "REVISION_CONFLICT");
        };
    }
}
