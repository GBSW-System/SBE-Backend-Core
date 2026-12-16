package com.mirukusora26.sbe.bridge;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import ch.qos.logback.classic.Level;
import ch.qos.logback.classic.Logger;
import ch.qos.logback.classic.spi.ILoggingEvent;
import ch.qos.logback.core.read.ListAppender;
import com.mirukusora26.sbe.grpc.bridge.v1.*;
import io.grpc.ManagedChannel;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.slf4j.LoggerFactory;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.HttpHeaders;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.junit.jupiter.api.Assertions.*;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.post;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

/** 학사 위임 토큰의 발급·검증 요청과 응답에 쓰이는 값이 MVC 로그에서는 가려지는지 검증한다. */
@WebMvcTest(SchoolBridgeController.class)
@Import(WebSecurityConfig.class)
class SchoolBridgeControllerTest {
    /** 인증이 필요한 요청과 RPC 대역의 인자를 일치시키는 테스트용 Bearer 헤더다. */
    private static final String AUTH = "Bearer service-fixture";
    /** MVC 로그에서 원본 위임 토큰을 찾는 데 사용하는 테스트용 표식이다. */
    private static final String TOKEN = "synthetic-delegation-serialization-marker";
    /** 서블릿 컨테이너 없이 보안 필터와 컨트롤러에 HTTP 요청을 전달한다. */
    @Autowired MockMvc mvc;
    /** 실제 gRPC 연결을 열지 않고 스텁을 구성하기 위한 채널 대역이다. */
    @MockitoBean ManagedChannel channel;
    /** 호출자의 인증 헤더에 맞는 RPC 스텁을 돌려주는 게이트웨이 대역이다. */
    @MockitoBean GatewayRpc gateway;
    /** 학사 위임 RPC의 응답과 오류를 재현하고 전달된 요청을 확인하는 대역이다. */
    private SchoolBridgeGrpc.SchoolBridgeBlockingStub rpc;

    /** 학사 위임 요청의 인증 헤더가 맞을 때 해당 RPC 스텁을 돌려주도록 설정한다. */
    @BeforeEach
    void setup() {
        rpc = mock(SchoolBridgeGrpc.SchoolBridgeBlockingStub.class);
        when(gateway.forSession(any(SchoolBridgeGrpc.SchoolBridgeBlockingStub.class), eq(AUTH))).thenReturn(rpc);
    }

    /**
     * 위임 토큰은 HTTP 본문과 RPC에서 전달되지만 MVC 디버그 로그에는 마스킹된 표현만 남는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void tokensRemainUsableOnTheWireAndRedactedInMvcBodyLogging() throws Exception {
        var logger = (Logger) LoggerFactory.getLogger("org.springframework.web.servlet.mvc.method.annotation");
        var previous = logger.getLevel();
        var logs = new ListAppender<ILoggingEvent>();
        logs.start();
        logger.addAppender(logs);
        logger.setLevel(Level.DEBUG);
        try {
            var issue = DelegationRequest.newBuilder().setServiceId(4).setScope("timetable.self").build();
            when(rpc.delegate(issue)).thenReturn(Delegation.newBuilder().setToken(TOKEN).setExpiresAt("soon").build());
            mvc.perform(post("/me/delegations").header(HttpHeaders.AUTHORIZATION, AUTH)
                    .contentType(MediaType.APPLICATION_JSON).content("{\"serviceId\":4,\"scope\":\"timetable.self\"}"))
                    .andExpect(status().isOk()).andExpect(jsonPath("$.token").value(TOKEN));

            var resolve = ResolveRequest.newBuilder().setToken(TOKEN).setScope("timetable.self").setWeekOf("2026-11-23").build();
            when(rpc.resolve(resolve)).thenReturn(Subject.newBuilder().setUserId(7).setServiceId(4)
                    .addDays(DayClass.newBuilder().setDate("2026-11-23").setClassId(11))
                    .addDays(DayClass.newBuilder().setDate("2026-11-24")).build());
            mvc.perform(post("/service-account/delegations/resolve").header(HttpHeaders.AUTHORIZATION, AUTH)
                    .contentType(MediaType.APPLICATION_JSON)
                    .content("{\"token\":\"" + TOKEN + "\",\"scope\":\"timetable.self\",\"weekOf\":\"2026-11-23\"}"))
                    .andExpect(status().isOk()).andExpect(jsonPath("$.days[0].classId").value(11))
                    .andExpect(jsonPath("$.days[1].date").value("2026-11-24")).andExpect(jsonPath("$.days[1].classId").doesNotExist());

            var roster = ResolveRequest.newBuilder().setToken(TOKEN).setScope("roster.delegated")
                    .setClassId(11).setAfter(2).setLimit(4).build();
            when(rpc.delegatedRoster(roster)).thenReturn(RosterPage.getDefaultInstance());
            mvc.perform(post("/service-account/delegations/roster?after=2&limit=4").header(HttpHeaders.AUTHORIZATION, AUTH)
                    .contentType(MediaType.APPLICATION_JSON)
                    .content("{\"token\":\"" + TOKEN + "\",\"scope\":\"roster.delegated\",\"classId\":11}"))
                    .andExpect(status().isOk());
            // 토큰을 응답으로 전달한 뒤에도, 발급·검증 본문을 출력한 로그에서는 원문을 찾을 수 없어야 한다.
            var messages = logs.list.stream().map(ILoggingEvent::getFormattedMessage).toList();
            assertTrue(messages.stream().anyMatch(m -> m.contains("DelegationToken[redacted]")));
            assertTrue(messages.stream().filter(m -> m.contains("ResolutionBody[redacted]")).count() >= 2);
            assertFalse(messages.stream().anyMatch(m -> m.contains(TOKEN)));
        } finally {
            logger.setLevel(previous);
            logger.detachAppender(logs);
            logs.stop();
        }
    }

    /**
     * 위임 토큰·scope·학급·주 시작일의 타입이 틀리면 코어를 호출하기 전에 HTTP 400을 반환하는지 확인한다.
     *
     * @throws Exception 테스트 요청을 MVC 필터와 컨트롤러에서 처리하는 중 예외가 발생한 경우
     */
    @Test
    void malformedScopeOrResourceDoesNotReachRpc() throws Exception {
        for (String body : new String[]{
                "{\"token\":{},\"scope\":\"roster.delegated\"}",
                "{\"token\":\"fixture\",\"scope\":false}",
                "{\"token\":\"fixture\",\"scope\":\"roster.delegated\",\"classId\":2.5}",
                "{\"token\":\"fixture\",\"scope\":\"timetable.self\",\"weekOf\":3}"}) {
            mvc.perform(post("/service-account/delegations/resolve").header(HttpHeaders.AUTHORIZATION, AUTH)
                    .contentType(MediaType.APPLICATION_JSON).content(body)).andExpect(status().isBadRequest());
        }
        verifyNoInteractions(rpc);
    }
    @Test
    void onlyExplicitStudentChecksReceiveStudentProof() throws Exception {
        var request = ResolveRequest.newBuilder().setToken(TOKEN).setScope("example.self").build();
        var subject = Subject.newBuilder().setUserId(7).setServiceId(4);
        when(rpc.resolve(request)).thenReturn(subject.build(), subject.setIsStudent(false).build(),
                subject.setIsStudent(true).build());
        String body = "{\"scope\":\"example.self\",\"token\":\"" + TOKEN + "\"";
        for (int code : new int[]{503, 403, 200}) {
            var result = mvc.perform(post("/service-account/delegations/resolve")
                    .header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                    .content(body + ",\"requireStudent\":true}")).andExpect(status().is(code));
            if (code == 200) result.andExpect(jsonPath("$.isStudent").value(true));
        }
        mvc.perform(post("/service-account/delegations/resolve").header(HttpHeaders.AUTHORIZATION, AUTH)
                .contentType(MediaType.APPLICATION_JSON).content(body + "}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.isStudent").doesNotExist());
    }
}
