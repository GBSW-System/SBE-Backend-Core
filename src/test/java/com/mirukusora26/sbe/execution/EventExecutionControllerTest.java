package com.mirukusora26.sbe.execution;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.web.WebSecurityConfig;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.execution.v1.*;
import io.grpc.ManagedChannel;
import io.grpc.Status;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.webmvc.test.autoconfigure.WebMvcTest;
import org.springframework.context.annotation.Import;
import org.springframework.http.HttpHeaders;
import org.springframework.http.MediaType;
import org.springframework.test.context.bean.override.mockito.MockitoBean;
import org.springframework.test.web.servlet.MockMvc;

import static org.hamcrest.Matchers.containsString;
import static org.mockito.Mockito.*;
import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.*;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.*;

@WebMvcTest(EventExecutionController.class)
@Import(WebSecurityConfig.class)
class EventExecutionControllerTest {
    private static final String AUTH = "Bearer fixture";
    private static final String JOBS = "/service-account/jobs";
    @Autowired MockMvc mvc;
    @MockitoBean ManagedChannel channel;
    @MockitoBean GatewayRpc gateway;
    private EventExecutionGrpc.EventExecutionBlockingStub rpc;

    @BeforeEach
    void useTestRpc() {
        rpc = mock(EventExecutionGrpc.EventExecutionBlockingStub.class);
        when(gateway.forSession(any(EventExecutionGrpc.EventExecutionBlockingStub.class), eq(AUTH))).thenReturn(rpc);
    }

    @Test
    void claimReturns204ForEmptyQueueAndUncachedTypedPayloadForWork() throws Exception {
        var job = JobDelivery.newBuilder().setJobId(17).setAttempt(2).setEventId("event-1")
                .setEventType("academic.student.class_changed").setEventVersion(1)
                .setPayloadJson("{\"student_id\":4}").setLeaseToken("receipt").setLeaseUntilUnixSeconds(910).build();
        when(rpc.claimJob(Empty.getDefaultInstance())).thenReturn(ClaimJobResponse.getDefaultInstance(),
                ClaimJobResponse.newBuilder().setJob(job).build());

        mvc.perform(post(JOBS + "/claim").header(HttpHeaders.AUTHORIZATION, AUTH)).andExpect(status().isNoContent());
        mvc.perform(post(JOBS + "/claim").header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isOk()).andExpect(header().string("Cache-Control", containsString("no-store")))
                .andExpect(jsonPath("$.eventId").value("event-1")).andExpect(jsonPath("$.payload.student_id").value(4))
                .andExpect(jsonPath("$.attempt").value(2)).andExpect(jsonPath("$.leaseToken").value("receipt"));
    }

    @Test
    void scheduleRejectsFractionalTimeAndSendsIdempotencyKey() throws Exception {
        mvc.perform(post(JOBS).header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                .content("{\"taskKey\":\"sync\",\"runAtUnixSeconds\":8.5,\"idempotencyKey\":\"one\"}"))
                .andExpect(status().isBadRequest());
        verifyNoInteractions(rpc);
        var schedule = ScheduleTaskRequest.newBuilder().setTaskKey("sync").setRunAtUnixSeconds(8)
                .setIdempotencyKey("one").build();
        when(rpc.scheduleTask(schedule)).thenReturn(JobId.newBuilder().setJobId(11).build());
        mvc.perform(post(JOBS).header(HttpHeaders.AUTHORIZATION, AUTH).contentType(MediaType.APPLICATION_JSON)
                .content("{\"taskKey\":\"sync\",\"runAtUnixSeconds\":8,\"idempotencyKey\":\"one\"}"))
                .andExpect(status().isOk()).andExpect(jsonPath("$.jobId").value(11));
    }

    @Test
    void mapsStaleLeaseAndExplicitServiceSubscription() throws Exception {
        var receipt = JobReceipt.newBuilder().setJobId(11).setLeaseToken("old").build();
        when(rpc.ackJob(receipt)).thenThrow(Status.ABORTED.asRuntimeException());
        mvc.perform(post(JOBS + "/11/ack").header(HttpHeaders.AUTHORIZATION, AUTH)
                .contentType(MediaType.APPLICATION_JSON).content("{\"leaseToken\":\"old\"}"))
                .andExpect(status().isConflict()).andExpect(jsonPath("$.code").value("JOB_CONFLICT"));

        String event = "academic.student.class_changed";
        mvc.perform(put("/admin/services/3/subscriptions/" + event).header(HttpHeaders.AUTHORIZATION, AUTH))
                .andExpect(status().isNoContent());
        verify(rpc).setSubscription(SetSubscriptionRequest.newBuilder().setServiceId(3).setEventType(event).setEnabled(true).build());
    }
}
