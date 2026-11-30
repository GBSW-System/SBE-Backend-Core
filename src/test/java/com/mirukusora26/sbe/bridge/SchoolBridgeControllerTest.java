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

@WebMvcTest(SchoolBridgeController.class)
@Import(WebSecurityConfig.class)
class SchoolBridgeControllerTest {
    private static final String AUTH = "Bearer service-fixture";
    private static final String TOKEN = "synthetic-delegation-serialization-marker";
    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private SchoolBridgeGrpc.SchoolBridgeBlockingStub rpc;

    @BeforeEach
    void setup() {
        rpc = mock(SchoolBridgeGrpc.SchoolBridgeBlockingStub.class);
        when(gateway.forSession(any(SchoolBridgeGrpc.SchoolBridgeBlockingStub.class), eq(AUTH))).thenReturn(rpc);
    }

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
}
