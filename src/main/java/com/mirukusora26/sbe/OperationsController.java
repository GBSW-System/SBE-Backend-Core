package com.mirukusora26.sbe;

import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.ops.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import io.grpc.StatusRuntimeException;
import org.springframework.http.CacheControl;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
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
class OperationsController {
    private static final String SERVICES = "/admin/services";
    private static final String SERVICE = SERVICES + "/{serviceId}";
    private static final String ACCOUNTS = SERVICE + "/accounts";
    private static final String WINDOWS = SERVICE + "/maintenance";
    private static final String SCHEMA = SERVICE + "/configuration/schema";
    private static final String FEATURES = SERVICE + "/features";
    private static final String ADMIN_JOBS = SERVICE + "/jobs";
    private static final String OWN_JOBS = "/service-account/jobs";
    private static final String OWN_SUBSCRIPTIONS = "/service-account/subscriptions";
    private static final String OWN_FEATURES = "/service-account/features";
    private static final String AUDIT = "/admin/audit";
    private static final String PRIVATE_ACCESS = "/admin/privacy/access";
    private static final String EVENTS = "/admin/events/types";
    private static final String METRICS = "/admin/ops/metrics";
    private static final String READY = "/admin/ops/readiness";

    private final OperationsGrpc.OperationsBlockingStub stub;
    private final GatewayRpc gateway;
    private final JsonMapper json;

    OperationsController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = OperationsGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    private OperationsGrpc.OperationsBlockingStub rpc(String bearer) {
        return gateway.forSession(stub, bearer);
    }

    private static long integer(JsonNode v) {
        if (!v.isIntegralNumber() || !v.canConvertToLong()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        return v.longValue();
    }

    private static String string(JsonNode v) {
        if (!v.isString()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        return v.stringValue();
    }

    private static ServiceKey key(long id) {
        return ServiceKey.newBuilder().setServiceId(id).build();
    }

    private static ServicePageRequest page(long id, Long beforeId) {
        var b = ServicePageRequest.newBuilder().setServiceId(id);
        if (beforeId != null) b.setBeforeId(beforeId);
        return b.build();
    }

    private static ResponseEntity<?> ok(Object body) {
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    record Page<T>(List<T> items, Long nextBeforeId) {}
    record Version(long id, long revision) {
        static Version from(Revision r) { return new Version(r.getId(), r.getRevision()); }
    }
    record ServiceView(long id, String code, String name, String description, String status, long revision) {}
    record AccountView(long id, String name, String status, long revision, long createdAt, List<String> scopes) {}
    record Secret(long accountId, String accessToken, long revision) {
        @Override public String toString() { return "ServiceCredential[redacted]"; }
    }
    record Window(long id, long startAt, long endAt, String reason, String status, long revision) {}
    record Readiness(long serviceId, String serviceStatus, boolean catalogReady, List<Long> inactiveDependencies, boolean underMaintenance) {}
    record Schema(long revision, JsonNode schema) {}
    record SchemaCheck(boolean valid, long schemaRevision) {}
    record Feature(long id, String code, String name, boolean enabled, long revision) {}
    record Event(String type, int version) {}
    record JobView(long id, String type, String status, long attempts, long maxAttempts, long availableAt, String errorCode) {}
    record AttemptView(long id, long number, String status, long startedAt, Long finishedAt, String errorCode) {}
    record AuditView(long id, String actorType, Long actorUserId, Long serviceId, String action, String result,
                    String resourceType, String resourceId, String requestId, long occurredAt) {}
    record MetricView(long waitingJobs, long runningJobs, long deadLetterJobs, long waitingEvents,
                      long deadLetterEvents, long oldestReadyJobAgeSeconds, long poolSize, long idleConnections) {}
    record CoreReadiness(boolean databaseReady) {}

    static RequestMatcher[] readMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                p.matcher(HttpMethod.GET, SERVICES),
                p.matcher(HttpMethod.GET, ACCOUNTS),
                p.matcher(HttpMethod.GET, WINDOWS),
                p.matcher(HttpMethod.GET, SERVICE + "/readiness"),
                p.matcher(HttpMethod.GET, SCHEMA),
                p.matcher(HttpMethod.GET, FEATURES),
                p.matcher(HttpMethod.GET, OWN_FEATURES),
                p.matcher(HttpMethod.GET, EVENTS),
                p.matcher(HttpMethod.GET, SERVICE + "/subscriptions"),
                p.matcher(HttpMethod.GET, OWN_SUBSCRIPTIONS),
                p.matcher(HttpMethod.GET, OWN_JOBS),
                p.matcher(HttpMethod.GET, OWN_JOBS + "/{jobId}/attempts"),
                p.matcher(HttpMethod.GET, ADMIN_JOBS),
                p.matcher(HttpMethod.GET, ADMIN_JOBS + "/{jobId}/attempts"),
                p.matcher(HttpMethod.GET, AUDIT),
                p.matcher(HttpMethod.GET, PRIVATE_ACCESS),
                p.matcher(HttpMethod.GET, METRICS),
                p.matcher(HttpMethod.GET, READY)
        };
    }

    static RequestMatcher[] writeMatchers() {
        var p = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                p.matcher(HttpMethod.PUT, SERVICE + "/metadata"),
                p.matcher(HttpMethod.PUT, SERVICE + "/dependencies"),
                p.matcher(HttpMethod.POST, ACCOUNTS + "/{accountId}/rotate"),
                p.matcher(HttpMethod.PUT, ACCOUNTS + "/{accountId}/scopes"),
                p.matcher(HttpMethod.POST, WINDOWS),
                p.matcher(HttpMethod.PUT, WINDOWS + "/{windowId}/status"),
                p.matcher(HttpMethod.PUT, SCHEMA),
                p.matcher(HttpMethod.POST, SERVICE + "/configuration/validate"),
                p.matcher(HttpMethod.PUT, FEATURES + "/{code}"),
                p.matcher(HttpMethod.POST, ADMIN_JOBS + "/{jobId}/redrive")
        };
    }

    @GetMapping(SERVICES)
    ResponseEntity<?> services(@RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = PageRequest.newBuilder();
        if (beforeId != null) b.setBeforeId(beforeId);
        var r = rpc(bearer).listServices(b.build());
        return ok(new Page<>(r.getServicesList().stream().map(x -> new ServiceView(x.getId(), x.getCode(), x.getName(), x.hasDescription() ? x.getDescription() : null, x.getStatus(), x.getRevision())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    @PutMapping(value = SERVICE + "/metadata", consumes = "application/json")
    ResponseEntity<?> metadata(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = MetadataChange.newBuilder().setServiceId(serviceId)
                .setExpectedRevision(integer(body.path("expectedRevision"))).setName(string(body.path("name")));
        if (body.hasNonNull("description")) b.setDescription(string(body.path("description")));
        return ok(Version.from(rpc(bearer).updateMetadata(b.build())));
    }

    @PutMapping(value = SERVICE + "/dependencies", consumes = "application/json")
    ResponseEntity<?> dependencies(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = DependencyChange.newBuilder().setServiceId(serviceId)
                .setExpectedRevision(integer(body.path("expectedRevision")));
        var ids = body.path("requiredServiceIds");
        if (!ids.isArray() || ids.size() > 64) throw Status.INVALID_ARGUMENT.asRuntimeException();
        for (var id : ids) b.addRequiredServiceIds(integer(id));
        return ok(Version.from(rpc(bearer).setDependencies(b.build())));
    }

    @GetMapping(ACCOUNTS)
    ResponseEntity<?> accounts(@PathVariable long serviceId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).listAccounts(page(serviceId, beforeId));
        return ok(new Page<>(r.getAccountsList().stream().map(x -> new AccountView(x.getId(), x.getName(), x.getStatus(), x.getRevision(), x.getCreatedAt(), x.getScopesList())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    @PutMapping(value = ACCOUNTS + "/{accountId}/scopes", consumes = "application/json")
    ResponseEntity<?> accountScopes(@PathVariable long serviceId, @PathVariable long accountId,
            @RequestBody ObjectNode body, @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = AccountScopeChange.newBuilder().setServiceId(serviceId).setAccountId(accountId)
                .setExpectedRevision(integer(body.path("expectedRevision")));
        var scopes = body.path("scopes");
        if (!scopes.isArray()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        for (var scope : scopes) b.addScopes(string(scope));
        return ok(Version.from(rpc(bearer).setAccountScopes(b.build())));
    }

    @PostMapping(value = ACCOUNTS + "/{accountId}/rotate", consumes = "application/json")
    ResponseEntity<?> rotate(@PathVariable long serviceId,
            @PathVariable long accountId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).rotateAccount(RotationRequest.newBuilder().setServiceId(serviceId).setAccountId(accountId)
                .setExpectedRevision(integer(body.path("expectedRevision"))).build());
        return ok(new Secret(r.getAccountId(), r.getAccessToken(), r.getRevision()));
    }

    @GetMapping(WINDOWS)
    ResponseEntity<?> windows(@PathVariable long serviceId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).listMaintenance(page(serviceId, beforeId));
        return ok(new Page<>(r.getWindowsList().stream().map(x -> new Window(x.getId(), x.getStartAt(), x.getEndAt(), x.getReason(), x.getStatus(), x.getRevision())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    @PostMapping(value = WINDOWS, consumes = "application/json")
    ResponseEntity<?> schedule(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = MaintenanceRequest.newBuilder().setServiceId(serviceId).setReason(string(body.path("reason")))
                .setStartAt(integer(body.path("startAt"))).setEndAt(integer(body.path("endAt")));
        return ok(Version.from(rpc(bearer).scheduleMaintenance(b.build())));
    }

    @PutMapping(value = WINDOWS + "/{windowId}/status", consumes = "application/json")
    ResponseEntity<?> transition(@PathVariable long serviceId,
            @PathVariable long windowId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = MaintenanceState.newBuilder().setServiceId(serviceId).setWindowId(windowId)
                .setExpectedRevision(integer(body.path("expectedRevision"))).setStatus(string(body.path("status")));
        return ok(Version.from(rpc(bearer).changeMaintenance(b.build())));
    }

    @GetMapping(SERVICE + "/readiness")
    ResponseEntity<?> readiness(@PathVariable long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).getReadiness(key(serviceId));
        return ok(new Readiness(r.getServiceId(), r.getServiceStatus(), r.getCatalogReady(), r.getInactiveDependenciesList(), r.getUnderMaintenance()));
    }

    @GetMapping(SCHEMA)
    ResponseEntity<?> schema(@PathVariable long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).getSchema(key(serviceId));
        return ok(new Schema(r.getRevision(), r.hasSchemaJson() ? json.readTree(r.getSchemaJson()) : null));
    }

    @PutMapping(value = SCHEMA, consumes = "application/json")
    ResponseEntity<?> schemaChange(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = SchemaChange.newBuilder().setServiceId(serviceId).setExpectedRevision(integer(body.path("expectedRevision")));
        if (!body.has("schema")) throw Status.INVALID_ARGUMENT.asRuntimeException();
        if (body.hasNonNull("schema")) b.setSchemaJson(json.writeValueAsString(body.get("schema")));
        return ok(Version.from(rpc(bearer).setSchema(b.build())));
    }

    @PostMapping(value = SERVICE + "/configuration/validate", consumes = "application/json")
    ResponseEntity<?> validate(@PathVariable long serviceId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        if (!body.has("configuration")) throw Status.INVALID_ARGUMENT.asRuntimeException();
        var r = rpc(bearer).validateConfiguration(ValidationRequest.newBuilder().setServiceId(serviceId)
                .setConfigurationJson(json.writeValueAsString(body.get("configuration"))).build());
        return ok(new SchemaCheck(r.getValid(), r.getSchemaRevision()));
    }

    @GetMapping(FEATURES)
    ResponseEntity<?> flags(@PathVariable long serviceId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        if (serviceId <= 0) throw Status.INVALID_ARGUMENT.asRuntimeException();
        return featurePage(serviceId, beforeId, bearer);
    }

    @GetMapping(OWN_FEATURES)
    ResponseEntity<?> ownFlags(@RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return featurePage(0, beforeId, bearer);
    }

    @PutMapping(value = FEATURES + "/{code}", consumes = "application/json")
    ResponseEntity<?> setFlag(@PathVariable long serviceId,
            @PathVariable String code,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        if (!body.path("enabled").isBoolean()) throw Status.INVALID_ARGUMENT.asRuntimeException();
        var b = FlagChange.newBuilder().setServiceId(serviceId).setCode(code).setName(string(body.path("name")))
                .setEnabled(body.get("enabled").booleanValue()).setExpectedRevision(integer(body.path("expectedRevision")));
        return ok(Version.from(rpc(bearer).setFlag(b.build())));
    }

    @GetMapping(EVENTS)
    ResponseEntity<?> eventTypes(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).eventTypes(Empty.getDefaultInstance());
        return ok(r.getEventsList().stream().map(x -> new Event(x.getType(), x.getVersion())).toList());
    }

    @GetMapping(OWN_SUBSCRIPTIONS)
    ResponseEntity<?> ownSubscriptions(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return ok(rpc(bearer).ownSubscriptions(Empty.getDefaultInstance()).getEventTypesList());
    }

    @GetMapping(SERVICE + "/subscriptions")
    ResponseEntity<?> subscriptions(@PathVariable long serviceId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return ok(rpc(bearer).subscriptions(key(serviceId)).getEventTypesList());
    }

    @GetMapping(OWN_JOBS)
    ResponseEntity<?> ownJobs(@RequestParam(required = false) String status,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return jobs(null, status, beforeId, bearer);
    }

    @GetMapping(OWN_JOBS + "/{jobId}/attempts")
    ResponseEntity<?> ownAttempts(@PathVariable long jobId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return attempts(null, jobId, beforeId, bearer);
    }

    @GetMapping(ADMIN_JOBS)
    ResponseEntity<?> adminJobs(@PathVariable long serviceId,
            @RequestParam(required = false) String status,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return jobs(serviceId, status, beforeId, bearer);
    }

    @GetMapping(ADMIN_JOBS + "/{jobId}/attempts")
    ResponseEntity<?> adminAttempts(@PathVariable long serviceId,
            @PathVariable long jobId,
            @RequestParam(required = false) Long beforeId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return attempts(serviceId, jobId, beforeId, bearer);
    }

    @PostMapping(value = ADMIN_JOBS + "/{jobId}/redrive", consumes = "application/json")
    ResponseEntity<?> redrive(@PathVariable long serviceId,
            @PathVariable long jobId,
            @RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var b = RedriveRequest.newBuilder().setServiceId(serviceId).setJobId(jobId).setExpectedAttempts(integer(body.path("expectedAttempts")));
        return ok(Version.from(rpc(bearer).redriveJob(b.build())));
    }

    @GetMapping(AUDIT)
    ResponseEntity<?> audit(@RequestParam(required = false) Long beforeId,
            @RequestParam(required = false) Long actorUserId,
            @RequestParam(required = false) Long targetUserId,
            @RequestParam(required = false) Long serviceId,
            @RequestParam(required = false) String requestId,
            @RequestParam(required = false) Long from,
            @RequestParam(required = false) Long until,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return auditPage(false, beforeId, actorUserId, targetUserId, serviceId, requestId, from, until, bearer);
    }

    @GetMapping(PRIVATE_ACCESS)
    ResponseEntity<?> privacyAccess(@RequestParam(required = false) Long beforeId,
            @RequestParam(required = false) Long actorUserId,
            @RequestParam(required = false) Long targetUserId,
            @RequestParam(required = false) Long serviceId,
            @RequestParam(required = false) String requestId,
            @RequestParam(required = false) Long from,
            @RequestParam(required = false) Long until,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return auditPage(true, beforeId, actorUserId, targetUserId, serviceId, requestId, from, until, bearer);
    }

    @GetMapping(METRICS)
    ResponseEntity<?> metrics(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        var r = rpc(bearer).getMetrics(Empty.getDefaultInstance());
        return ok(new MetricView(r.getWaitingJobs(), r.getRunningJobs(), r.getDeadLetterJobs(), r.getWaitingEvents(),
                r.getDeadLetterEvents(), r.getOldestReadyJobAgeSeconds(), r.getPoolSize(), r.getIdleConnections()));
    }

    @GetMapping(READY)
    ResponseEntity<?> coreHealth(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String bearer) {
        return ok(new CoreReadiness(rpc(bearer).coreReadiness(Empty.getDefaultInstance()).getDatabaseReady()));
    }

    private ResponseEntity<?> featurePage(long serviceId, Long beforeId, String bearer) {
        var r = rpc(bearer).listFlags(page(serviceId, beforeId));
        return ok(new Page<>(r.getFeaturesList().stream().map(x -> new Feature(x.getId(), x.getCode(), x.getName(), x.getEnabled(), x.getRevision())).toList(),
                        r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    private ResponseEntity<?> jobs(Long serviceId, String status, Long beforeId, String bearer) {
        var b = JobQuery.newBuilder();
        if (serviceId != null) b.setServiceId(serviceId);
        if (status != null) b.setStatus(status);
        if (beforeId != null) b.setBeforeId(beforeId);
        var r = rpc(bearer).listJobs(b.build());
        return ok(new Page<>(r.getJobsList().stream().map(x -> new JobView(x.getId(), x.getType(), x.getStatus(),
                x.getAttempts(), x.getMaxAttempts(), x.getAvailableAt(), x.hasErrorCode() ? x.getErrorCode() : null)).toList(),
                r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    private ResponseEntity<?> attempts(Long serviceId, long jobId, Long beforeId, String bearer) {
        var b = AttemptQuery.newBuilder().setJobId(jobId);
        if (serviceId != null) b.setServiceId(serviceId);
        if (beforeId != null) b.setBeforeId(beforeId);
        var r = rpc(bearer).listAttempts(b.build());
        return ok(new Page<>(r.getAttemptsList().stream().map(x -> new AttemptView(x.getId(), x.getNumber(),
                x.getStatus(), x.getStartedAt(), x.hasFinishedAt() ? x.getFinishedAt() : null,
                x.hasErrorCode() ? x.getErrorCode() : null)).toList(), r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    private ResponseEntity<?> auditPage(boolean privacy, Long beforeId, Long actorUserId, Long targetUserId,
            Long serviceId, String requestId, Long from, Long until, String bearer) {
        var b = AuditQuery.newBuilder().setPrivacy(privacy);
        if (beforeId != null) b.setBeforeId(beforeId);
        if (actorUserId != null) b.setActorUserId(actorUserId);
        if (targetUserId != null) b.setTargetUserId(targetUserId);
        if (serviceId != null) b.setServiceId(serviceId);
        if (requestId != null) b.setRequestId(requestId);
        if (from != null) b.setFromTime(from);
        if (until != null) b.setUntilTime(until);
        var r = rpc(bearer).searchAudit(b.build());
        return ok(new Page<>(r.getEntriesList().stream().map(x -> new AuditView(x.getId(), x.getActorType(),
                x.hasActorUserId() ? x.getActorUserId() : null, x.hasServiceId() ? x.getServiceId() : null,
                x.getAction(), x.getResult(), x.hasResourceType() ? x.getResourceType() : null,
                x.hasResourceId() ? x.getResourceId() : null, x.hasRequestId() ? x.getRequestId() : null,
                x.getOccurredAt())).toList(), r.hasNextBeforeId() ? r.getNextBeforeId() : null));
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> failure(StatusRuntimeException e) {
        if (e.getStatus().getCode() == Status.Code.FAILED_PRECONDITION) {
            return ApiError.response(HttpStatus.CONFLICT, "OPERATION_PRECONDITION_FAILED");
        }
        return ApiError.fromGrpc(e, "RESOURCE_NOT_FOUND", "REVISION_CONFLICT");
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalidBody() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
