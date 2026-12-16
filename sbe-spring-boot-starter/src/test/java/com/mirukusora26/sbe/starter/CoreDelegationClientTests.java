package com.mirukusora26.sbe.starter;

import java.time.LocalDate;
import java.util.Optional;
import java.util.stream.Collectors;
import java.util.stream.IntStream;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;
import org.junit.jupiter.params.provider.ValueSource;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.http.MediaType;
import org.springframework.test.web.client.MockRestServiceServer;
import org.springframework.web.client.RestClient;
import org.springframework.web.server.ResponseStatusException;

import static org.assertj.core.api.Assertions.*;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.client.match.MockRestRequestMatchers.*;
import static org.springframework.test.web.client.response.MockRestResponseCreators.*;

/** 코어의 위임 확인 요청과 응답을 재현해 사용자 권한 및 날짜별 학급 검증을 시험한다. */
class CoreDelegationClientTests {
    /** 코어가 발급하는 위임 토큰의 길이와 접두사를 재현한 테스트용 문자열이다. */
    private static final String TOKEN = "sbe_dlg_" + "a".repeat(43);
    /** 테스트 위임 토큰을 사용자가 서브 서비스로 보낼 Authorization 헤더 형태로 감싼 값이다. */
    private static final String BEARER = "Bearer " + TOKEN;
    /** 실제 네트워크 연결 없이 코어 요청의 URL을 대조할 기준 주소다. */
    private static final String BASE = "http://localhost/api/sbe";
    /** 스타터가 사용자 위임을 확인할 때 호출해야 하는 코어 엔드포인트다. */
    private static final String RESOLVE = BASE + "/service-account/delegations/resolve";
    /** 모의 서버와 검증 대상 클라이언트가 같은 요청 설정을 사용하게 하는 REST 빌더다. */
    private final RestClient.Builder builder = RestClient.builder().baseUrl(BASE)
            .defaultHeader(HttpHeaders.AUTHORIZATION, "Bearer fixture-service");
    /** 위임 확인 요청의 경로·본문을 검사하고 각 테스트의 코어 응답을 제공한다. */
    private final MockRestServiceServer server = MockRestServiceServer.bindTo(builder).build();
    /** 인증된 서비스용 REST 클라이언트를 모의 서버에 연결하는 대역이다. */
    private final CoreApiClient core = mock(CoreApiClient.class);
    /** 코어가 반환한 서비스 ID를 테스트 서비스 7과 비교하는 위임 검증기다. */
    private final CoreDelegationClient client = new CoreDelegationClient(Optional.of(core), 7);

    /** 실제 코어 대신 요청과 응답을 검증할 모의 서버를 클라이언트에 연결한다. */
    CoreDelegationClientTests() {
        when(core.http()).thenReturn(builder.build());
    }

    /** 컨트롤러가 지정한 권한과 사용자 위임 토큰을 본문에 보내고 승인된 사용자 식별자를 반환하는지 검증한다. */
    @Test
    void resolvesTheUserUnderTheScopeChosenByTheController() {
        server.expect(requestTo(RESOLVE)).andExpect(method(HttpMethod.POST))
                .andExpect(header(HttpHeaders.AUTHORIZATION, "Bearer fixture-service"))
                .andExpect(content().json("{\"token\":\"" + TOKEN + "\",\"scope\":\"meals.manage\"}"))
                .andRespond(withSuccess("{\"userId\":3,\"serviceId\":7}", MediaType.APPLICATION_JSON));
        assertThat(client.requireUser(BEARER, "meals.manage")).isEqualTo(3);
        server.verify();
    }

    /**
     * 잘못된 위임 토큰을 받으면 코어에 요청하기 전에 인증 오류를 반환하는지 검증한다.
     *
     * @param auth 요청의 Authorization 헤더에 담을 잘못된 값
     */
    @ParameterizedTest
    @ValueSource(strings = {"", "Bearer ", "Bearer regular-user-token", "Bearer sbe_dlg_short"})
    void rejectsMissingOrWrongTokenTypeBeforeContactingTheCore(String auth) {
        assertDenied(() -> client.requireUser(auth, "timetable.manage"), HttpStatus.UNAUTHORIZED);
        verifyNoInteractions(core);
    }

    /**
     * 코어의 인증 오류와 서버 오류가 호출자에게 올바른 HTTP 상태로 전달되는지 검증한다.
     *
     * @param coreStatus 모의 코어에서 반환할 상태 코드
     * @param serviceStatus 호출자에게 기대하는 상태 코드
     */
    @ParameterizedTest
    @CsvSource({"401,401", "403,403", "500,503", "307,503"})
    void neverAcceptsAnUpstreamError(int coreStatus, int serviceStatus) {
        server.expect(requestTo(RESOLVE)).andRespond(withStatus(HttpStatus.valueOf(coreStatus)));
        assertDenied(() -> client.requireUser(BEARER, "meals.manage"), HttpStatus.valueOf(serviceStatus));
        server.verify();
    }

    /**
     * 사용자 또는 서비스 식별자가 잘못된 응답을 위임 승인에 사용하지 않는지 검증한다.
     *
     * @param subject 모의 코어에서 성공 상태와 함께 반환할 응답 본문
     */
    @ParameterizedTest
    @ValueSource(strings = {
            "{\"userId\":3,\"serviceId\":8}", "{\"serviceId\":7}", "{\"userId\":0,\"serviceId\":7}",
            "{\"userId\":3,\"serviceId\":7.5}", "{}", "corrupted JSON"
    })
    void requiresAPositiveUserAndMatchingServiceId(String subject) {
        server.expect(requestTo(RESOLVE)).andRespond(withSuccess(subject, MediaType.APPLICATION_JSON));
        assertDenied(() -> client.requireUser(BEARER, "timetable.manage"), HttpStatus.BAD_GATEWAY);
        server.verify();
    }

    /** 코어 연결이나 대상 서비스 식별자 설정이 없으면 사용자 작업을 허가하지 않는지 검증한다. */
    @Test
    void anUnconfiguredVerifierFailsClosed() {
        var offline = new CoreDelegationClient(Optional.empty(), 7);
        assertDenied(() -> offline.requireUser(BEARER, "timetable.manage"), HttpStatus.SERVICE_UNAVAILABLE);
        assertDenied(() -> new CoreDelegationClient(Optional.of(core), 0).requireUser(BEARER, "timetable.manage"),
                HttpStatus.SERVICE_UNAVAILABLE);
        verifyNoInteractions(core);
    }

    /** 월요일부터 일요일까지 날짜별 학급 배정을 검증할 테스트 주의 시작일이다. */
    private static final LocalDate MONDAY = LocalDate.of(2026, 11, 30);

    /** 일주일 중 배정이 있는 날에만 학급 식별자가 채워지는지 검증한다. */
    @Test
    void restrictsTimetableReadsToTheClassAssignedOnEachDate() {
        String days = IntStream.range(0, 7).mapToObj(i -> day(i, i == 0 || i == 3 ? 12 : null))
                .collect(Collectors.joining(","));
        server.expect(requestTo(RESOLVE))
                .andExpect(content().json("{\"token\":\"" + TOKEN + "\",\"scope\":\"timetable.self\",\"weekOf\":\"2026-11-30\"}"))
                .andRespond(withSuccess("{\"userId\":3,\"serviceId\":7,\"days\":[" + days + "]}", MediaType.APPLICATION_JSON));
        var week = client.requireTimetableWeek(BEARER, MONDAY);
        assertThat(week).hasSize(7);
        assertThat(week.getFirst()).isEqualTo(new CoreDelegationClient.DayClass(MONDAY, 12L));
        assertThat(week.get(1)).isEqualTo(new CoreDelegationClient.DayClass(MONDAY.plusDays(1), null));
        server.verify();
    }

    /**
     * 날짜 수, 날짜 순서 또는 학급 식별자가 잘못된 일주일 응답을 거부하는지 검증한다.
     *
     * @param variant 누락된 날짜, 어긋난 날짜, 잘못된 학급 식별자 중 재현할 경우
     */
    @ParameterizedTest
    @ValueSource(ints = {0, 1, 2})
    void rejectsMissingDaysWrongDatesAndNonPositiveClassGrants(int variant) {
        int count = variant == 0 ? 6 : 7;
        String days = IntStream.range(0, count)
                .mapToObj(i -> day(variant == 1 ? i + 1 : i, variant == 2 ? 0 : 12))
                .collect(Collectors.joining(","));
        server.expect(requestTo(RESOLVE)).andRespond(withSuccess("{\"userId\":3,\"serviceId\":7,\"days\":[" + days + "]}",
                MediaType.APPLICATION_JSON));
        assertDenied(() -> client.requireTimetableWeek(BEARER, MONDAY), HttpStatus.BAD_GATEWAY);
        server.verify();
    }

    /**
     * 지정한 날짜와 선택적 학급 식별자로 일주일 응답에 들어갈 하루치 JSON을 만든다.
     *
     * @param offset 기준 월요일부터 지난 일수
     * @param classId 배정된 학급 식별자. 배정이 없으면 null이다.
     * @return 코어의 날짜별 학급 응답을 본뜬 JSON 문자열
     */
    private static String day(int offset, Integer classId) {
        return "{\"date\":\"" + MONDAY.plusDays(offset) + "\"" + (classId == null ? "" : ",\"classId\":" + classId) + "}";
    }

    /**
     * 위임 확인을 거부한 예외에 기대한 HTTP 상태 코드가 담겼는지 검증한다.
     *
     * @param action 예외를 발생시켜야 하는 위임 확인 작업
     * @param expected 거부 사유에 대응하는 HTTP 상태
     */
    private static void assertDenied(Runnable action, HttpStatus expected) {
        assertThatThrownBy(action::run).isInstanceOfSatisfying(ResponseStatusException.class,
                error -> assertThat(error.getStatusCode()).isEqualTo(expected));
    }
    @Test
    void studentOnlyRequestsRequireAnExplicitConfirmation() {
        for (var extra : new String[]{"", ",\"isStudent\":\"true\"", ",\"isStudent\":false", ",\"isStudent\":true"}) {
            server.expect(requestTo(RESOLVE)).andExpect(content().json(
                    "{\"scope\":\"practice.self\",\"requireStudent\":true}"))
                    .andRespond(withSuccess("{\"userId\":3,\"serviceId\":7" + extra + "}", MediaType.APPLICATION_JSON));
        }
        assertDenied(() -> client.requireStudent(BEARER, "practice.self"), HttpStatus.BAD_GATEWAY);
        assertDenied(() -> client.requireStudent(BEARER, "practice.self"), HttpStatus.BAD_GATEWAY);
        assertDenied(() -> client.requireStudent(BEARER, "practice.self"), HttpStatus.FORBIDDEN);
        assertThat(client.requireStudent(BEARER, "practice.self")).isEqualTo(3);
        server.verify();
    }

    @Test
    void academicWeekUsesItsOwnApprovedScope() {
        String days = IntStream.range(0, 7).mapToObj(i -> day(i, 12)).collect(Collectors.joining(","));
        server.expect(requestTo(RESOLVE)).andExpect(content().json(
                "{\"scope\":\"academic.placements.self\",\"weekOf\":\"2026-11-30\"}"))
                .andRespond(withSuccess("{\"userId\":3,\"serviceId\":7,\"days\":[" + days + "]}", MediaType.APPLICATION_JSON));
        assertThat(client.requireAcademicWeek(BEARER, MONDAY)).hasSize(7);
        server.verify();
    }
}
