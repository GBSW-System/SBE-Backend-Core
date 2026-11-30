package com.mirukusora26.sbe.execution;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.ApiError;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.execution.v1.*;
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

import java.util.Map;

@RestController
public class EventExecutionController {
    private static final String SUBSCRIPTION = "/admin/services/{serviceId}/subscriptions/{eventType}";
    private static final String JOBS = "/service-account/jobs";
    private static final String JOB = JOBS + "/{jobId}";
    private final EventExecutionGrpc.EventExecutionBlockingStub stub;
    private final GatewayRpc gateway;
    private final JsonMapper json;

    EventExecutionController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = EventExecutionGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    public static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                paths.matcher(HttpMethod.PUT, SUBSCRIPTION), paths.matcher(HttpMethod.DELETE, SUBSCRIPTION),
                paths.matcher(HttpMethod.POST, JOBS), paths.matcher(HttpMethod.DELETE, JOB),
                paths.matcher(HttpMethod.POST, JOBS + "/claim"),
                paths.matcher(HttpMethod.POST, JOB + "/ack"), paths.matcher(HttpMethod.POST, JOB + "/nack")
        };
    }

    public static RequestMatcher[] readMatchers() {
        return new RequestMatcher[]{PathPatternRequestMatcher.withDefaults().matcher(HttpMethod.GET, JOB)};
    }

    private ResponseEntity<Void> subscription(long serviceId, String eventType, boolean enabled, String auth) {
        var request = SetSubscriptionRequest.newBuilder().setServiceId(serviceId)
                .setEventType(eventType).setEnabled(enabled).build();
        gateway.forSession(stub, auth).setSubscription(request);
        return ResponseEntity.noContent().build();
    }

    @PutMapping(SUBSCRIPTION)
    ResponseEntity<Void> subscribe(@PathVariable long serviceId, @PathVariable String eventType,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        return subscription(serviceId, eventType, true, auth);
    }

    @DeleteMapping(SUBSCRIPTION)
    ResponseEntity<Void> unsubscribe(@PathVariable long serviceId, @PathVariable String eventType,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        return subscription(serviceId, eventType, false, auth);
    }

    @PostMapping(value = JOBS, consumes = "application/json")
    ResponseEntity<?> schedule(@RequestBody ObjectNode body,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        var task = body.path("taskKey");
        var time = body.path("runAtUnixSeconds");
        var key = body.path("idempotencyKey");
        if (!task.isString() || !time.isIntegralNumber() || !time.canConvertToLong() || !key.isString()) {
            return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
        }
        var request = ScheduleTaskRequest.newBuilder().setTaskKey(task.stringValue())
                .setIdempotencyKey(key.stringValue()).setRunAtUnixSeconds(time.longValue()).build();
        return ResponseEntity.ok(Map.of("jobId", gateway.forSession(stub, auth).scheduleTask(request).getJobId()));
    }

    @DeleteMapping(JOB)
    ResponseEntity<Void> cancel(@PathVariable long jobId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        gateway.forSession(stub, auth).cancelTask(JobId.newBuilder().setJobId(jobId).build());
        return ResponseEntity.noContent().build();
    }

    // 리스 토큰과 학적 정보가 MVC의 응답 디버그 문자열에 남지 않게 한다.
    record Delivery(long jobId, String eventId, String eventType, int eventVersion,
                    JsonNode payload, long attempt, String leaseToken, long leaseUntilUnixSeconds) {
        @Override public String toString() { return "Delivery[jobId=" + jobId + "]"; }
    }

    @PostMapping(JOBS + "/claim")
    ResponseEntity<?> claim(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        var result = gateway.forSession(stub, auth).claimJob(Empty.getDefaultInstance());
        if (!result.hasJob()) {
            return ResponseEntity.noContent().build();
        }
        var job = result.getJob();
        var body = new Delivery(job.getJobId(), job.hasEventId() ? job.getEventId() : null,
                job.getEventType(), job.getEventVersion(), json.readTree(job.getPayloadJson()),
                job.getAttempt(), job.getLeaseToken(), job.getLeaseUntilUnixSeconds());
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    record Lease(String leaseToken) {
        @Override public String toString() { return "Lease[redacted]"; }
    }

    private JobReceipt receipt(long id, Lease lease) {
        if (lease.leaseToken() == null) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return JobReceipt.newBuilder().setJobId(id).setLeaseToken(lease.leaseToken()).build();
    }

    @PostMapping(value = JOB + "/ack", consumes = "application/json")
    ResponseEntity<Void> ack(@PathVariable long jobId, @RequestBody Lease lease,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        gateway.forSession(stub, auth).ackJob(receipt(jobId, lease));
        return ResponseEntity.noContent().build();
    }

    @PostMapping(value = JOB + "/nack", consumes = "application/json")
    ResponseEntity<Void> nack(@PathVariable long jobId, @RequestBody Lease lease,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        gateway.forSession(stub, auth).nackJob(receipt(jobId, lease));
        return ResponseEntity.noContent().build();
    }

    @GetMapping(JOB)
    ResponseEntity<?> status(@PathVariable long jobId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        var result = gateway.forSession(stub, auth).getJob(JobId.newBuilder().setJobId(jobId).build());
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(Map.of(
                "jobId", result.getJobId(), "status", result.getStatus(), "attempts", result.getAttempts(),
                "maxAttempts", result.getMaxAttempts(), "availableAtUnixSeconds", result.getAvailableAtUnixSeconds()));
    }

    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> rpcError(StatusRuntimeException error) {
        if (error.getStatus().getCode() == Status.Code.FAILED_PRECONDITION) {
            return ApiError.response(HttpStatus.CONFLICT, "SERVICE_INACTIVE");
        }
        return ApiError.fromGrpc(error, "JOB_OR_SERVICE_NOT_FOUND", "JOB_CONFLICT");
    }

    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalidBody() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
