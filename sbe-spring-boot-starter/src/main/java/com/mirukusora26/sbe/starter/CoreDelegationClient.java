package com.mirukusora26.sbe.starter;

import com.fasterxml.jackson.annotation.JsonInclude;
import java.time.DayOfWeek;
import java.time.LocalDate;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.regex.Pattern;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.web.client.RestClientException;
import org.springframework.web.server.ResponseStatusException;
import tools.jackson.databind.JsonNode;

/** 코어에서 위임 토큰의 소유자, 대상 서비스와 현재 권한을 확인한다. */
public final class CoreDelegationClient {
    /** Authorization 헤더 전체가 위임 토큰 형식과 맞을 때만 토큰 부분을 추출한다. */
    private static final Pattern BEARER = Pattern.compile("Bearer (sbe_dlg_[A-Za-z0-9_-]{43})");
    /** 서비스 토큰이 설정된 배포에서만 제공되는 코어 연결이다. 값이 없으면 위임 검증 요청을 거절한다. */
    private final Optional<CoreApiClient> core;
    /** 코어가 반환한 위임 대상과 대조할 이 서비스의 ID다. */
    private final long serviceId;

    /**
     * 코어 연결과 이 서비스의 식별자를 위임 검증에 사용한다.
     *
     * @param core 서비스 계정이 설정되면 사용할 코어 연결
     * @param serviceId 위임 확인 응답과 대조할 서비스 식별자
     */
    CoreDelegationClient(Optional<CoreApiClient> core, long serviceId) {
        this.core = core;
        this.serviceId = serviceId;
    }

    /**
     * 사용자의 위임 범위와 필요한 주간 정보를 코어에 확인하는 요청 본문이다.
     *
     * @param token 호출자가 제시한 사용자 위임 토큰
     * @param scope 이번 작업에 필요한 권한 이름
     * @param weekOf 주간 수업 조회를 시작할 월요일. 다른 요청에서는 생략한다.
     */
    private record Resolve(String token, String scope, @JsonInclude(JsonInclude.Include.NON_NULL) String weekOf) {
        /**
         * 위임 토큰이 로그에 노출되지 않도록 요청 객체의 문자열 표현을 제한한다.
         *
         * @return 토큰이 가려진 고정 문자열
         */
        @Override
        public String toString() {
            return "Resolve[redacted]";
        }
    }

    /**
     * 호출할 엔드포인트가 요구하는 권한을 위임받았는지 확인한다.
     *
     * @param authorization 요청의 Authorization 헤더 값
     * @param requiredScope 엔드포인트에서 요구하는 권한 이름
     * @return 코어가 인증한 사용자 식별자
     * @throws ResponseStatusException 사용자 위임을 확인할 수 없는 경우
     */
    public long requireUser(String authorization, String requiredScope) {
        if (requiredScope == null || requiredScope.isBlank()) {
            throw new IllegalArgumentException("엔드포인트의 필수 위임 범위를 지정하세요.");
        }
        return resolve(authorization, requiredScope, null).get("userId").longValue();
    }

    /**
     * 특정 날짜에 사용자가 수강할 수 있는 학급을 나타낸다.
     *
     * @param date 조회 대상 날짜
     * @param classId 해당 날짜의 학급 식별자. 배정된 학급이 없으면 null이다.
     */
    public record DayClass(LocalDate date, Long classId) {}

    /**
     * 사용자 위임을 확인하고 월요일부터 일요일까지 날짜별 학급 배정을 조회한다.
     *
     * @param authorization 요청의 Authorization 헤더 값
     * @param monday 조회할 주의 월요일
     * @return 날짜 순서로 정렬된 일주일의 학급 배정
     * @throws IllegalArgumentException 시작 날짜가 월요일이 아닌 경우
     * @throws ResponseStatusException 사용자 위임을 확인할 수 없거나 주간 응답이 잘못된 경우
     */
    public List<DayClass> requireTimetableWeek(String authorization, LocalDate monday) {
        if (monday == null || monday.getDayOfWeek() != DayOfWeek.MONDAY) {
            throw new IllegalArgumentException("시간표 조회 기간은 월요일부터 시작합니다.");
        }
        var days = resolve(authorization, "timetable.self", monday.toString()).path("days");
        if (!days.isArray() || days.size() != 7) {
            throw invalidSubject();
        }
        var result = new ArrayList<DayClass>(7);
        for (int index = 0; index < 7; index++) {
            // 코어 응답의 순서와 날짜를 함께 검사해 다른 날짜의 학급을 잘못 연결하지 않도록 한다.
            var date = monday.plusDays(index);
            var day = days.get(index);
            var classId = day.get("classId");
            if (!date.toString().equals(day.path("date").asString())
                    || (classId != null && !classId.isNull() && !positiveId(classId))) {
                throw invalidSubject();
            }
            result.add(new DayClass(date, classId == null || classId.isNull() ? null : classId.longValue()));
        }
        return List.copyOf(result);
    }

    /**
     * 코어가 인증한 사용자 식별자와 위임 대상 서비스를 확인한다.
     *
     * @param authorization 요청의 Authorization 헤더 값
     * @param scope 확인할 권한 이름
     * @param weekOf 주간 배정 조회의 시작일. 일반 위임 확인에서는 null이다.
     * @return 사용자와 위임 대상 서비스가 일치한 코어 응답
     */
    private JsonNode resolve(String authorization, String scope, String weekOf) {
        var bearer = BEARER.matcher(authorization == null ? "" : authorization);
        if (!bearer.matches()) {
            throw new ResponseStatusException(HttpStatus.UNAUTHORIZED, "사용자 위임 토큰이 필요합니다.");
        }
        if (core.isEmpty() || serviceId < 1) {
            throw new ResponseStatusException(HttpStatus.SERVICE_UNAVAILABLE, "코어 연결 설정을 확인하세요.");
        }

        try {
            // 서비스 계정 인증은 코어 전용 헤더로 전달하고 사용자의 위임 토큰은 본문에 담는다.
            return core.get().http().post().uri("/service-account/delegations/resolve")
                    .contentType(MediaType.APPLICATION_JSON)
                    .body(new Resolve(bearer.group(1), scope, weekOf))
                    .exchange((request, response) -> {
                        var status = response.getStatusCode();
                        if (status.value() == 401 || status.value() == 403) {
                            throw new ResponseStatusException(status, "위임 토큰과 요청 권한을 확인하세요.");
                        }
                        if (status.value() != 200) {
                            throw new ResponseStatusException(HttpStatus.SERVICE_UNAVAILABLE, "코어 인증 서비스 오류");
                        }
                        JsonNode subject;
                        try {
                            subject = response.bodyTo(JsonNode.class);
                        } catch (RestClientException e) {
                            throw invalidSubject();
                        }
                        if (subject == null || !positiveId(subject.path("userId"))
                                || !positiveId(subject.path("serviceId")) || subject.get("serviceId").longValue() != serviceId) {
                            throw invalidSubject();
                        }
                        return subject;
                    });
        } catch (RestClientException e) {
            throw new ResponseStatusException(HttpStatus.SERVICE_UNAVAILABLE, "코어 인증 서비스를 사용할 수 없습니다.");
        }
    }

    /**
     * 식별자가 long 범위에 들어오는 양의 정수인지 확인한다.
     *
     * @param id 응답에서 읽은 식별자 노드
     * @return 유효한 양의 정수이면 true
     */
    private static boolean positiveId(JsonNode id) {
        return id.isIntegralNumber() && id.canConvertToLong() && id.longValue() > 0;
    }

    /**
     * 위임 확인에 필요한 코어 응답이 잘못된 경우의 오류를 구성한다.
     *
     * @return 호출자에게 전달할 HTTP 502 예외
     */
    private static ResponseStatusException invalidSubject() {
        return new ResponseStatusException(HttpStatus.BAD_GATEWAY, "코어 인증 응답이 올바르지 않습니다.");
    }
}
