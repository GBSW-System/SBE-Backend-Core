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

/** 학교 서비스의 이벤트 구독과 영속 작업의 등록·수령·완료를 HTTP 요청으로 연결한다. */
@RestController
public class EventExecutionController {
    /** 관리자가 서비스별로 이벤트 유형을 구독·해제하는 경로. */
    private static final String SUBSCRIPTION = "/admin/services/{serviceId}/subscriptions/{eventType}";
    /** 서비스 계정이 작업을 예약하거나 수령하는 기본 경로. */
    private static final String JOBS = "/service-account/jobs";
    /** 개별 작업의 상태 조회와 결과 통지에 쓰는 기본 경로. */
    private static final String JOB = JOBS + "/{jobId}";
    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final EventExecutionGrpc.EventExecutionBlockingStub stub;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;
    /** REST 본문과 gRPC가 주고받는 JSON 문자열 간 변환에 사용한다. */
    private final JsonMapper json;

    /**
     * 공유 gRPC 채널로 이벤트·작업 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     * @param json 요청과 응답의 JSON 값을 읽고 쓰는 매퍼
     */
    EventExecutionController(ManagedChannel channel, GatewayRpc gateway, JsonMapper json) {
        this.stub = EventExecutionGrpc.newBlockingStub(channel);
        this.gateway = gateway;
        this.json = json;
    }

    /**
     * CSRF 예외 및 접근 규칙에 등록할 이 도메인의 변경 요청 경로를 지정한다.
     *
     * @return 메서드와 경로를 함께 검사하는 요청 매처 목록
     */
    public static RequestMatcher[] writeMatchers() {
        var paths = PathPatternRequestMatcher.withDefaults();
        return new RequestMatcher[]{
                paths.matcher(HttpMethod.PUT, SUBSCRIPTION), paths.matcher(HttpMethod.DELETE, SUBSCRIPTION),
                paths.matcher(HttpMethod.POST, JOBS), paths.matcher(HttpMethod.DELETE, JOB),
                paths.matcher(HttpMethod.POST, JOBS + "/claim"),
                paths.matcher(HttpMethod.POST, JOB + "/ack"), paths.matcher(HttpMethod.POST, JOB + "/nack")
        };
    }

    /**
     * Spring Security가 이 도메인의 조회 요청을 식별할 HTTP 메서드와 경로를 모은다.
     *
     * @return 허용할 조회 요청 매처 목록
     */
    public static RequestMatcher[] readMatchers() {
        return new RequestMatcher[]{PathPatternRequestMatcher.withDefaults().matcher(HttpMethod.GET, JOB)};
    }

    /**
     * 서비스와 이벤트 종류를 고정해 구독 상태를 코어에 전달한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param eventType 구독·발행하거나 조회하는 이벤트 유형
     * @param enabled 기능 또는 구독의 활성 여부
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    private ResponseEntity<Void> subscription(long serviceId, String eventType, boolean enabled, String auth) {
        var request = SetSubscriptionRequest.newBuilder().setServiceId(serviceId)
                .setEventType(eventType).setEnabled(enabled).build();
        gateway.forSession(stub, auth).setSubscription(request);
        return ResponseEntity.noContent().build();
    }

    /**
     * 서비스에 지정한 이벤트 유형의 구독을 설정한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param eventType 구독·발행하거나 조회하는 이벤트 유형
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @PutMapping(SUBSCRIPTION)
    ResponseEntity<Void> subscribe(@PathVariable long serviceId, @PathVariable String eventType,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        return subscription(serviceId, eventType, true, auth);
    }

    /**
     * 서비스의 지정 이벤트 구독을 해제한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param eventType 구독·발행하거나 조회하는 이벤트 유형
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @DeleteMapping(SUBSCRIPTION)
    ResponseEntity<Void> unsubscribe(@PathVariable long serviceId, @PathVariable String eventType,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        return subscription(serviceId, eventType, false, auth);
    }

    /**
     * 예약 시간과 중복 요청 방지 키 등 실행 조건을 읽어 작업을 등록한다.
     *
     * @param body {@code taskKey}, {@code runAtUnixSeconds}, {@code idempotencyKey} 값을 읽을 JSON 본문
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 생성되거나 기존 요청과 일치하는 작업 ID
     */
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

    /**
     * 요청자의 서비스 작업을 취소하도록 코어에 전달한다.
     *
     * @param jobId 처리 대상 작업 ID
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @DeleteMapping(JOB)
    ResponseEntity<Void> cancel(@PathVariable long jobId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        gateway.forSession(stub, auth).cancelTask(JobId.newBuilder().setJobId(jobId).build());
        return ResponseEntity.noContent().build();
    }

    // 리스 토큰과 학적 정보가 MVC의 응답 디버그 문자열에 남지 않게 한다.
    /**
     * 워커에게 넘기는 작업 본문, 현재 시도 번호, 작업 소유권 토큰과 만료 시각이다.
     *
     * @param jobId 처리 대상 작업 ID
     * @param eventId 작업의 원인이 된 이벤트 ID
     * @param eventType 구독·발행하거나 조회하는 이벤트 유형
     * @param eventVersion 이벤트 페이로드의 스키마 버전
     * @param payload 이벤트 또는 작업의 JSON 본문
     * @param attempt 현재 작업 처리 시도 번호
     * @param leaseToken 현재 작업 소유권을 확인할 토큰
     * @param leaseUntilUnixSeconds 현재 작업 임대가 만료되는 Unix 초
     */
    record Delivery(long jobId, String eventId, String eventType, int eventVersion,
                    JsonNode payload, long attempt, String leaseToken, long leaseUntilUnixSeconds) {
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override public String toString() { return "Delivery[jobId=" + jobId + "]"; }
    }

    /**
     * 인증된 서비스 계정이 처리할 작업 하나의 소유권을 요청한다.
     *
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 작업을 받으면 본문과 임대 정보, 없으면 HTTP 204
     */
    @PostMapping(JOBS + "/claim")
    ResponseEntity<?> claim(@RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        var result = gateway.forSession(stub, auth).claimJob(Empty.getDefaultInstance());
        // 빈 큐도 정상 결과다. 작업이 있을 때만 워커에게 임대 토큰을 전달한다.
        if (!result.hasJob()) {
            return ResponseEntity.noContent().build();
        }
        var job = result.getJob();
        var body = new Delivery(job.getJobId(), job.hasEventId() ? job.getEventId() : null,
                job.getEventType(), job.getEventVersion(), json.readTree(job.getPayloadJson()),
                job.getAttempt(), job.getLeaseToken(), job.getLeaseUntilUnixSeconds());
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(body);
    }

    /**
     * 작업을 수령한 워커가 완료 또는 실패를 통지할 때 돌려주는 소유권 증표다.
     *
     * @param leaseToken 현재 작업 소유권을 확인할 토큰
     */
    record Lease(String leaseToken) {
        /**
         * 로그나 디버그 출력에 민감한 필드가 포함되지 않도록 표시용 문자열을 사용한다.
         *
         * @return 민감한 값이 가려진 문자열
         */
        @Override public String toString() { return "Lease[redacted]"; }
    }

    /**
     * 대상 작업 ID와 소유권 토큰을 묶어 처리 결과 통지에 사용한다.
     *
     * @param id 결과를 통지할 작업 ID
     * @param lease 작업 수령 시 받은 소유권 증표
     * @return 작업 ID 및 임대 토큰을 담은 RPC 메시지
     */
    private JobReceipt receipt(long id, Lease lease) {
        if (lease.leaseToken() == null) {
            throw Status.INVALID_ARGUMENT.asRuntimeException();
        }
        return JobReceipt.newBuilder().setJobId(id).setLeaseToken(lease.leaseToken()).build();
    }

    /**
     * 현재 임대 토큰을 제시해 작업의 성공을 기록한다.
     *
     * @param jobId 처리 대상 작업 ID
     * @param lease 작업 수령 시 받은 소유권 증표
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @PostMapping(value = JOB + "/ack", consumes = "application/json")
    ResponseEntity<Void> ack(@PathVariable long jobId, @RequestBody Lease lease,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        gateway.forSession(stub, auth).ackJob(receipt(jobId, lease));
        return ResponseEntity.noContent().build();
    }

    /**
     * 현재 임대 토큰을 제시해 작업 처리 실패를 코어에 알린다.
     *
     * @param jobId 처리 대상 작업 ID
     * @param lease 작업 수령 시 받은 소유권 증표
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 성공 시 본문 없는 HTTP 204 응답
     */
    @PostMapping(value = JOB + "/nack", consumes = "application/json")
    ResponseEntity<Void> nack(@PathVariable long jobId, @RequestBody Lease lease,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        gateway.forSession(stub, auth).nackJob(receipt(jobId, lease));
        return ResponseEntity.noContent().build();
    }

    /**
     * 서비스 계정이 접근할 수 있는 작업의 상태를 조회한다.
     *
     * @param jobId 처리 대상 작업 ID
     * @param auth 호출자가 보낸 Authorization 헤더 값
     * @return 작업 ID와 실행 상태 정보
     */
    @GetMapping(JOB)
    ResponseEntity<?> status(@PathVariable long jobId,
            @RequestHeader(value = HttpHeaders.AUTHORIZATION, required = false) String auth) {
        var result = gateway.forSession(stub, auth).getJob(JobId.newBuilder().setJobId(jobId).build());
        return ResponseEntity.ok().cacheControl(CacheControl.noStore()).body(Map.of(
                "jobId", result.getJobId(), "status", result.getStatus(), "attempts", result.getAttempts(),
                "maxAttempts", result.getMaxAttempts(), "availableAtUnixSeconds", result.getAvailableAtUnixSeconds()));
    }

    /**
     * Rust의 gRPC 상태를 이 API의 HTTP 상태와 공개 오류 코드로 변환한다.
     *
     * @param error 코어 호출에서 발생한 gRPC 상태 예외
     * @return 공개 오류 코드와 요청 추적 ID를 담은 응답
     */
    @ExceptionHandler(StatusRuntimeException.class)
    ResponseEntity<ApiError> rpcError(StatusRuntimeException error) {
        if (error.getStatus().getCode() == Status.Code.FAILED_PRECONDITION) {
            return ApiError.response(HttpStatus.CONFLICT, "SERVICE_INACTIVE");
        }
        return ApiError.fromGrpc(error, "JOB_OR_SERVICE_NOT_FOUND", "JOB_CONFLICT");
    }

    /**
     * 이 API에서 해석할 수 없는 요청을 잘못된 입력으로 처리한다.
     *
     * @return 잘못된 요청을 나타내는 HTTP 400 응답
     */
    @ExceptionHandler({HttpMessageNotReadableException.class, MethodArgumentTypeMismatchException.class})
    ResponseEntity<ApiError> invalidBody() {
        return ApiError.response(HttpStatus.BAD_REQUEST, "INVALID_ARGUMENT");
    }
}
