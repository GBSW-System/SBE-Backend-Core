package com.mirukusora26.sbe.starter;

import java.time.Instant;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.UUID;
import java.util.regex.Pattern;
import org.springframework.core.ParameterizedTypeReference;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.http.ResponseEntity;
import org.springframework.web.client.RestClientException;

/**
 * 서비스 계정으로 코어에 작업을 예약하고, 코어가 발급한 리스로 작업 결과를 기록한다.
 *
 * <p>예약과 취소에는 {@code jobs.schedule}, 수령과 결과 통지 및 조회에는
 * {@code events.consume}이 필요하다. 코어가 재시도와 다음 실행 시각을 정한다.
 * 이 클라이언트에서 HTTP 오류가 발생하면 호출자가 재시도 여부를 결정한다.
 * 작업은 재전달될 수 있으므로 워커는 작업 ID를 기준으로 부수 효과를 중복 방지해야 한다.</p>
 */
public final class CoreJobsClient {
    private static final String JOBS = "/service-account/jobs";
    private static final String JOB = JOBS + "/{jobId}";
    private static final long MAX_UNIX_SECONDS = 253_402_300_799L;
    private static final Pattern TASK_KEY = Pattern.compile("[A-Za-z0-9._:-]{1,64}");
    private static final Pattern IDEMPOTENCY_KEY = Pattern.compile("[A-Za-z0-9._:-]{1,128}");

    private final CoreApiClient core;

    CoreJobsClient(CoreApiClient core) {
        this.core = core;
    }

    /**
     * 작업 키와 예약 시각을 코어에 저장하고 작업 ID를 돌려받는다.
     *
     * <p>예약 결과를 받지 못했다면 같은 멱등 키, 작업 키, 예약 시각을 사용해 다시 요청한다.
     * 예약 시각은 Unix 초 정밀도로 전송된다.</p>
     */
    public long schedule(String taskKey, Instant runAt, String idempotencyKey) {
        if (taskKey == null || !TASK_KEY.matcher(taskKey).matches()
                || idempotencyKey == null || !IDEMPOTENCY_KEY.matcher(idempotencyKey).matches()) {
            throw new IllegalArgumentException("작업 키 또는 멱등 키의 형식이 올바르지 않습니다.");
        }
        long unixSeconds = Objects.requireNonNull(runAt).getEpochSecond();
        if (unixSeconds < 0 || unixSeconds > MAX_UNIX_SECONDS) {
            throw new IllegalArgumentException("예약 시각이 지원 범위를 벗어났습니다.");
        }
        var response = core.http().post().uri(JOBS)
                .contentType(MediaType.APPLICATION_JSON).accept(MediaType.APPLICATION_JSON)
                .body(new ScheduleInput(taskKey, unixSeconds, idempotencyKey))
                .retrieve().toEntity(Scheduled.class);
        return requirePositiveId(requireBody(response).jobId());
    }

    /** 소속 서비스가 예약한 작업을 취소한다. 이미 취소한 예약에도 같은 요청을 보낼 수 있다. */
    public void cancel(long jobId) {
        requireNoContent(core.http().delete().uri(JOB, requirePositiveId(jobId)).retrieve().toBodilessEntity());
    }

    /**
     * 바로 실행할 수 있는 작업을 한 건 수령한다. 코어가 204를 반환하면 큐가 비어 있다.
     *
     * <p>수령 결과를 받지 못한 요청이 리스를 발급받았을 수 있다.
     * 코어는 그 리스가 만료된 뒤 작업을 다시 처리 대상으로 삼는다.</p>
     */
    public Optional<Claim> claim() {
        var response = core.http().post().uri(JOBS + "/claim").accept(MediaType.APPLICATION_JSON)
                .retrieve().toEntity(Claim.class);
        if (response.getStatusCode() == HttpStatus.NO_CONTENT) {
            return Optional.empty();
        }
        return Optional.of(requireBody(response));
    }

    /**
     * 작업의 부수 효과를 영속화한 뒤 현재 리스로 완료를 기록한다.
     *
     * <p>완료 응답을 받지 못했다면 작업 상태를 조회할 수 있다.
     * 같은 작업이 다시 전달되면 작업 ID로 효과를 중복 방지한다.</p>
     */
    public void ack(Claim claim) {
        report(claim, JOB + "/ack");
    }

    /** 작업의 실패를 기록한다. 코어가 시도 횟수에 따라 재실행 또는 최종 실패를 결정한다. */
    public void nack(Claim claim) {
        report(claim, JOB + "/nack");
    }

    /** 소속 서비스 작업의 현재 상태와 누적 시도 정보를 조회한다. */
    public JobState status(long jobId) {
        return requireBody(core.http().get().uri(JOB, requirePositiveId(jobId))
                .accept(MediaType.APPLICATION_JSON).retrieve().toEntity(JobState.class));
    }

    /** 소속 서비스의 작업을 조회한다. 상태와 이전 ID 커서가 null이면 각 필터를 생략한다. */
    public Page<JobSummary> list(String status, Long beforeId) {
        return requireBody(core.http().get().uri(uri -> uri.path(JOBS)
                        .queryParamIfPresent("status", Optional.ofNullable(status))
                        .queryParamIfPresent("beforeId", cursor(beforeId))
                        .build())
                .accept(MediaType.APPLICATION_JSON).retrieve().toEntity(new ParameterizedTypeReference<>() {}));
    }

    /** 작업의 시도 이력을 조회한다. 이전 ID 커서가 null이면 가장 최근 페이지부터 받는다. */
    public Page<Attempt> attempts(long jobId, Long beforeId) {
        requirePositiveId(jobId);
        return requireBody(core.http().get().uri(uri -> uri.path(JOB + "/attempts")
                        .queryParamIfPresent("beforeId", cursor(beforeId))
                        .build(jobId))
                .accept(MediaType.APPLICATION_JSON).retrieve().toEntity(new ParameterizedTypeReference<>() {}));
    }

    private void report(Claim claim, String path) {
        requireNoContent(core.http().post().uri(path, claim.jobId())
                .contentType(MediaType.APPLICATION_JSON).body(new Receipt(claim.leaseToken()))
                .retrieve().toBodilessEntity());
    }

    private static Optional<Long> cursor(Long value) {
        return Optional.ofNullable(value).map(CoreJobsClient::requirePositiveId);
    }

    private static long requirePositiveId(long value) {
        if (value <= 0) {
            throw new IllegalArgumentException("작업 ID와 이전 ID 커서는 양수여야 합니다.");
        }
        return value;
    }

    private static <T> T requireBody(ResponseEntity<T> response) {
        var body = response.getBody();
        if (response.getStatusCode() != HttpStatus.OK || body == null) {
            throw new RestClientException("코어 작업 응답에 필요한 데이터가 없습니다.");
        }
        return body;
    }

    private static void requireNoContent(ResponseEntity<Void> response) {
        if (response.getStatusCode() != HttpStatus.NO_CONTENT) {
            throw new RestClientException("코어 작업 상태 변경을 확인할 수 없습니다.");
        }
    }

    private record ScheduleInput(String taskKey, long runAtUnixSeconds, String idempotencyKey) {}

    private record Scheduled(long jobId) {}

    private record Receipt(UUID leaseToken) {
        @Override public String toString() { return "Receipt[redacted]"; }
    }

    /**
     * 현재 작업 시도에만 유효한 리스와 작업 본문이다. 예약에서 생성된 작업은 이벤트 ID가 null이다.
     * 리스 토큰과 본문은 로그·추적 정보에 기록하지 않는다.
     */
    public record Claim(long jobId, UUID eventId, String eventType, int eventVersion,
                        Map<String, Object> payload, long attempt, UUID leaseToken, long leaseUntilUnixSeconds) {
        public Claim {
            requirePositiveId(jobId);
            Objects.requireNonNull(leaseToken);
        }

        @Override public String toString() { return "Claim[jobId=" + jobId + ", attempt=" + attempt + "]"; }
    }

    /** 개별 작업의 현재 상태와 다시 실행 가능한 시각이다. */
    public record JobState(long jobId, String status, long attempts, long maxAttempts, long availableAtUnixSeconds) {}

    /** 작업 목록에 표시하는 실행 요약이다. 시각 필드는 Unix 초다. */
    public record JobSummary(long id, String type, String status, long attempts, long maxAttempts,
                             long availableAt, String errorCode) {}

    /** 한 번의 실행 결과다. 진행 중인 시도의 종료 시각과 정상 시도의 오류 코드는 null일 수 있다. */
    public record Attempt(long id, long number, String status, long startedAt, Long finishedAt, String errorCode) {}

    /** 현재 페이지와 다음 요청의 이전 ID 커서다. 마지막 페이지의 커서는 null이다. */
    public record Page<T>(List<T> items, Long nextBeforeId) {}
}
